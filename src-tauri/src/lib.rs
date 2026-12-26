pub use streamline_core::*;

use streamline_core::tab_jobs::TabJobs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use streamline_core::models::{
    ActiveSessionItem, ColumnItem, ConnectionProfile, DiffReport, DiffRequest, EngineKind, ErGraph,
    FederationRequest, ImportColumnSpec, ImportPreview, ObjectItem, QueryResultPayload,
    ResultSetGrid, SavedSnippet, TableProfileReport,
};
#[cfg(target_os = "macos")]
use tauri::{Emitter, Manager};
use tauri::State;

#[derive(Debug, Clone, serde::Serialize)]
struct LaunchArgs {
    server: Option<String>,
    database: Option<String>,
    vpax_path: Option<String>,
}

struct AppState {
    active_queries: TabJobs,
    next_run_id: AtomicU64,
    all_queries_cancel: Mutex<Option<Arc<AtomicBool>>>,
    load_test_cancel: Mutex<Option<Arc<AtomicBool>>>,
    active_traces: TabJobs,
    launch_args: Mutex<LaunchArgs>,
}

fn sanitize_launch_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("%server%")
        || trimmed.eq_ignore_ascii_case("%database%")
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn parse_launch_args() -> LaunchArgs {
    let args: Vec<String> = std::env::args().collect();
    let mut server = None;
    let mut database = None;
    let mut vpax_path = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--server" | "-s" => {
                if let Some(val) = args.get(i + 1) {
                    server = sanitize_launch_arg(val);
                    i += 1;
                }
            }
            "--database" | "-d" => {
                if let Some(val) = args.get(i + 1) {
                    database = sanitize_launch_arg(val);
                    i += 1;
                }
            }
            other if other.starts_with("--server=") => {
                server = sanitize_launch_arg(other.trim_start_matches("--server="));
            }
            other if other.starts_with("--database=") => {
                database = sanitize_launch_arg(other.trim_start_matches("--database="));
            }
            other if !other.starts_with('-') && other.to_ascii_lowercase().ends_with(".vpax") => {
                vpax_path = sanitize_launch_arg(other);
            }
            _ => {}
        }
        i += 1;
    }
    LaunchArgs {
        server,
        database,
        vpax_path,
    }
}

#[tauri::command]
fn get_connections() -> Result<Vec<ConnectionProfile>, String> {
    store::try_load_connection_metadata()
}

#[tauri::command]
fn save_connection(profile: ConnectionProfile, clear_secrets: Option<bool>) -> Result<Vec<ConnectionProfile>, String> {
    store::upsert_connection_with_options(profile, clear_secrets.unwrap_or(false))
}

#[tauri::command]
fn delete_connection(id: String) -> Result<Vec<ConnectionProfile>, String> {
    store::remove_connection(&id)
}

#[tauri::command]
async fn test_connection(profile: ConnectionProfile) -> Result<String, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::test_connection(&profile).await
}

#[tauri::command]
async fn list_databases(profile: ConnectionProfile) -> Result<Vec<String>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::list_databases(&profile).await
}

#[tauri::command]
async fn list_objects(
    profile: ConnectionProfile,
    database: String,
) -> Result<Vec<ObjectItem>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::list_objects(&profile, &database).await
}

#[tauri::command]
async fn list_fabric_workspace_items(
    profile: ConnectionProfile,
    databases: Vec<String>,
) -> Result<Vec<streamline_core::fabric::WorkspaceObject>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::list_fabric_workspace_items(&profile, &databases).await
}

#[tauri::command]
async fn list_explorer_workspace_items(
    profile: ConnectionProfile,
    databases: Vec<String>,
    connect_fabric: Option<bool>,
) -> Result<streamline_core::fabric::ExplorerInventory, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    streamline_core::fabric::explorer_workspace_items(
        &profile, &databases, connect_fabric.unwrap_or(false),
    ).await
}

#[tauri::command]
async fn list_fabric_workspace_choices(
    profile: ConnectionProfile,
) -> Result<Vec<streamline_dax::rest_fallback::FabricWorkspaceInfo>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    streamline_core::fabric::workspace_choices(&profile).await
}

#[tauri::command]
async fn list_columns(
    profile: ConnectionProfile,
    database: String,
    schema: String,
    table: String,
) -> Result<Vec<ColumnItem>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::list_columns(&profile, &database, &schema, &table).await
}

#[tauri::command]
async fn script_object(
    profile: ConnectionProfile,
    database: String,
    schema: String,
    name: String,
    kind: String,
    item_id: Option<String>,
) -> Result<String, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::script_object_by_id(&profile, &database, &schema, &name, &kind, item_id.as_deref()).await
}

#[tauri::command]
async fn execute_query(
    state: State<'_, AppState>,
    tab_id: String,
    profile: ConnectionProfile,
    database: Option<String>,
    sql: String,
    max_rows: Option<usize>,
    estimated_plan: Option<bool>,
    actual_plan: Option<bool>,
) -> Result<QueryResultPayload, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    let limit = max_rows.unwrap_or(50_000).clamp(1, 200_000);
    let est_plan = estimated_plan.unwrap_or(false);
    let act_plan = actual_plan.unwrap_or(false);
    let my_run_id = state.next_run_id.fetch_add(1, Ordering::Relaxed);

    let handle = tokio::spawn(async move {
        dispatcher::execute_query(&profile, database.as_deref(), &sql, limit, est_plan, act_plan)
            .await
    });

    state.active_queries.start(&tab_id, my_run_id, handle.abort_handle());
    let result = handle.await;
    state.active_queries.finish(&tab_id, my_run_id);

    match result {
        Ok(res) => res,
        Err(e) if e.is_cancelled() => Err("Query cancelled by user.".to_string()),
        Err(e) => Err(format!("Query execution panicked: {}", e)),
    }
}

#[tauri::command]
fn cancel_query(state: State<'_, AppState>, tab_id: String) -> bool {
    state.active_queries.cancel(&tab_id)
}

#[tauri::command]
async fn entra_sso_login(profile: ConnectionProfile) -> Result<String, String> {
    let (scope, tag, label) = match profile.engine {
        EngineKind::Databricks => (
            entra_sso::SCOPE_DATABRICKS,
            entra_sso::TAG_DATABRICKS,
            "Databricks",
        ),
        EngineKind::PowerBi => (
            entra_sso::SCOPE_POWERBI,
            entra_sso::TAG_POWERBI,
            "Power BI / Fabric Semantic Models",
        ),
        _ => (
            entra_sso::SCOPE_SQL,
            entra_sso::TAG_SQL,
            "Fabric / Azure SQL",
        ),
    };
    entra_sso::clear_tokens_and_keychain_for_group(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
        tag,
    )?;
    if matches!(profile.engine, EngineKind::PowerBi | EngineKind::Fabric) {
        entra_sso::clear_tokens_and_keychain_for_group(
            &profile.id,
            &profile.group,
            &profile.tenant_id,
            &profile.username,
            entra_sso::TAG_FABRIC,
        )?;
        streamline_core::powerbi::clear_powerbi_az_token_cache();
        streamline_core::powerbi::clear_schema_cache();
        streamline_core::powerbi::clear_live_report_cache();
    }
    streamline_core::upstream_lineage::clear_upstream_cache();
    let _ = entra_sso::interactive_sign_in_for_group(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
        scope,
        tag,
        true,
    )
    .await?;
    Ok(format!("Signed in with Microsoft Entra ID SSO ({}).", label))
}

#[tauri::command]
async fn google_sso_login(profile: ConnectionProfile) -> Result<String, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    let conn_id = profile.id.clone();
    let cid = profile.google_client_id.clone();
    let csec = profile.google_client_secret.clone();
    tokio::task::spawn_blocking(move || {
        google_sso::clear_cached_token(&conn_id);
        let _ = google_sso::interactive_google_sso_login(&conn_id, &cid, &csec)?;
        streamline_core::upstream_lineage::clear_upstream_cache();
        Ok("Signed in with Google Cloud OAuth2 SSO (BigQuery).".to_string())
    })
    .await
    .map_err(|e| format!("Google SSO task panicked: {}", e))?
}

#[tauri::command]
fn refresh_azure_token() -> Result<String, String> {
    mssql::clear_azure_token_cache();
    powerbi::clear_powerbi_az_token_cache();
    powerbi::clear_schema_cache();
    powerbi::clear_live_report_cache();
    streamline_core::upstream_lineage::clear_upstream_cache();
    let _ = mssql::fetch_azure_cli_token()?;
    Ok("Azure Entra ID access token refreshed!".to_string())
}

#[tauri::command]
async fn azure_cli_login() -> Result<String, String> {
    tokio::task::spawn_blocking(|| {
        let candidates = platform::cli_candidates("az");
        let mut last_err = String::new();
        for bin in &candidates {
            match platform::run_cli_output(bin, &["login"]) {
                Ok(out) if out.status.success() => {
                    mssql::clear_azure_token_cache();
                    powerbi::clear_powerbi_az_token_cache();
                    powerbi::clear_schema_cache();
                    powerbi::clear_live_report_cache();
                    streamline_core::upstream_lineage::clear_upstream_cache();
                    let _ = mssql::fetch_azure_cli_token();
                    return Ok("Azure CLI login succeeded!".to_string());
                }
                Ok(out) => {
                    last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(format!("Azure CLI login failed: {}", last_err))
    })
    .await
    .map_err(|e| format!("Azure login task failed: {}", e))?
}

#[tauri::command]
async fn aws_native_sso_login(profile: ConnectionProfile) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        aws_sso::clear_cached_credentials(&profile.id);
        let region = if profile.aws_sso_region.trim().is_empty() {
            if profile.aws_region.trim().is_empty() {
                "ap-southeast-2"
            } else {
                profile.aws_region.trim()
            }
        } else {
            profile.aws_sso_region.trim()
        };
        let _ = aws_sso::interactive_sign_in(
            &profile.id,
            &profile.aws_sso_start_url,
            region,
            &profile.aws_sso_account_id,
            &profile.aws_sso_role_name,
        )?;
        streamline_core::upstream_lineage::clear_upstream_cache();
        Ok(format!(
            "AWS IAM Identity Center SSO succeeded (account {}, role {})",
            profile.aws_sso_account_id, profile.aws_sso_role_name
        ))
    })
    .await
    .map_err(|e| format!("AWS SSO task panicked: {}", e))?
}

#[tauri::command]
async fn aws_sso_login(aws_profile: String) -> Result<String, String> {
    let profile = if aws_profile.trim().is_empty() {
        "default".to_string()
    } else {
        aws_profile.trim().to_string()
    };
    if profile.starts_with('-')
        || profile.len() > 128
        || !profile
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@' | '/'))
    {
        return Err("Invalid AWS profile name.".to_string());
    }
    tokio::task::spawn_blocking(move || {
        let candidates = platform::cli_candidates("aws");
        let mut last_err = String::new();
        for bin in &candidates {
            match platform::run_cli_output(bin, &["sso", "login", "--profile", &profile]) {
                Ok(out) if out.status.success() => {
                    streamline_core::upstream_lineage::clear_upstream_cache();
                    return Ok(format!("AWS SSO login succeeded for profile '{}'!", profile));
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    last_err = if !stderr.is_empty() { stderr } else { stdout };
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(format!(
            "AWS SSO login failed for profile '{}': {}",
            profile, last_err
        ))
    })
    .await
    .map_err(|e| format!("AWS SSO task failed: {}", e))?
}

#[tauri::command]
async fn databricks_cli_login(host: String) -> Result<String, String> {
    let trimmed = host.trim().trim_end_matches('/');
    let url = if trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("http://") {
        return Err("Databricks workspace host must use https://.".to_string());
    } else {
        format!("https://{}", trimmed)
    };
    let parsed = url::Url::parse(&url).map_err(|_| "Invalid Databricks host URL.".to_string())?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
        return Err("Invalid Databricks HTTPS workspace URL.".to_string());
    }
    let clean_url = parsed.to_string();
    tokio::task::spawn_blocking(move || {
        let candidates = [
            "databricks",
            "/opt/homebrew/bin/databricks",
            "/usr/local/bin/databricks",
            "/usr/bin/databricks",
        ];
        let mut last_err = String::new();
        for bin in candidates {
            match std::process::Command::new(bin)
                .args(["auth", "login", "--host", &clean_url])
                .output()
            {
                Ok(out) if out.status.success() => {
                    streamline_core::upstream_lineage::clear_upstream_cache();
                    return Ok(format!("Databricks OAuth login succeeded for {}!", clean_url));
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    last_err = if !stderr.is_empty() { stderr } else { stdout };
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(format!("Databricks CLI login failed: {}", last_err))
    })
    .await
    .map_err(|e| format!("Databricks login task failed: {}", e))?
}

#[tauri::command]
async fn list_activity(
    profile: ConnectionProfile,
    database: Option<String>,
) -> Result<Vec<ActiveSessionItem>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::list_activity(&profile, database.as_deref()).await
}

#[tauri::command]
async fn kill_session(
    profile: ConnectionProfile,
    database: Option<String>,
    session_id: String,
) -> Result<String, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::kill_session(&profile, database.as_deref(), &session_id).await
}

fn validate_local_script_path(path: &str, for_write: bool) -> Result<std::path::PathBuf, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("File path cannot be empty.".into());
    }
    let p = std::path::PathBuf::from(trimmed);
    if !p.is_absolute() {
        return Err("Only absolute file paths are permitted.".into());
    }
    for comp in p.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err("Path traversal ('..') is not permitted.".into());
        }
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        ext.as_str(),
        "sql" | "dax" | "tmdl" | "py" | "ipynb" | "json" | "txt" | "md" | "csv" | "m" | "pq"
    ) {
        return Err(format!(
            "Unsupported script file extension '.{}' (allowed: .sql, .dax, .tmdl, .py, .ipynb, .json, .txt, .md, .csv, .m, .pq).",
            ext
        ));
    }
    if let Ok(meta) = std::fs::symlink_metadata(&p) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to follow symlinked script file.".into());
        }
        if !for_write && meta.len() > 16 * 1024 * 1024 {
            return Err("Refusing to read script file larger than 16 MB.".into());
        }
    }
    if for_write {
        if let Some(parent) = p.parent() {
            if let Ok(pmeta) = std::fs::symlink_metadata(parent) {
                if pmeta.file_type().is_symlink() {
                    return Err("Refusing to write into symlinked directory.".into());
                }
            }
        }
    }
    Ok(p)
}

#[tauri::command]
fn read_sql_file(path: String) -> Result<String, String> {
    let valid = validate_local_script_path(&path, false)?;
    std::fs::read_to_string(&valid).map_err(|e| format!("Failed reading {}: {}", valid.display(), e))
}

#[tauri::command]
fn write_sql_file(path: String, content: String) -> Result<(), String> {
    if content.len() > 16 * 1024 * 1024 {
        return Err("Refusing to write script content larger than 16 MB.".into());
    }
    let valid = validate_local_script_path(&path, true)?;
    std::fs::write(&valid, content).map_err(|e| format!("Failed writing {}: {}", valid.display(), e))
}

#[tauri::command]
fn get_ai_config() -> Result<ai::AiConfig, String> {
    ai::load_config()
}

#[tauri::command]
fn save_ai_config(config: ai::AiConfig) -> Result<ai::AiConfig, String> {
    ai::save_config(&config)?;
    ai::load_config()
}

#[tauri::command]
async fn test_ai_connection(config: ai::AiConfig) -> Result<String, String> {
    ai::test_connection(&config).await
}

#[tauri::command]
async fn ai_generate_sql(req: ai::AiSqlRequest) -> Result<ai::AiSqlResponse, String> {
    let cfg = ai::load_config()?;
    ai::generate_sql(&cfg, &req).await
}

#[tauri::command]
fn profile_grid(title: String, grid: ResultSetGrid) -> TableProfileReport {
    power_tools::profile_result_grid(&title, &grid)
}

#[tauri::command]
async fn profile_table(
    profile: ConnectionProfile,
    database: String,
    schema: String,
    table: String,
    sample_limit: Option<usize>,
) -> Result<TableProfileReport, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    power_tools::profile_table(&profile, &database, &schema, &table, sample_limit.unwrap_or(5000))
        .await
}

#[tauri::command]
async fn compare_tables(req: DiffRequest) -> Result<DiffReport, String> {
    let mut req = req;
    req.source.profile = store::resolve_profile_for_use(req.source.profile)?;
    req.target.profile = store::resolve_profile_for_use(req.target.profile)?;
    power_tools::compare_tables(&req).await
}

#[tauri::command]
async fn build_er_lineage(
    profile: ConnectionProfile,
    database: String,
    max_objects: Option<usize>,
    focus_object: Option<String>,
    schema_filter: Option<String>,
) -> Result<ErGraph, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    power_tools::build_er_lineage_scoped(
        &profile,
        &database,
        max_objects.unwrap_or(35),
        focus_object.as_deref(),
        schema_filter.as_deref(),
    )
    .await
}

#[tauri::command]
async fn run_federated_query(req: FederationRequest) -> Result<QueryResultPayload, String> {
    let mut req = req;
    for source in &mut req.sources {
        source.profile = store::resolve_profile_for_use(std::mem::take(&mut source.profile))?;
    }
    power_tools::run_federated_query(&req).await
}

#[tauri::command]
fn get_snippets() -> Vec<SavedSnippet> {
    store::load_snippets()
}

#[tauri::command]
fn save_snippets(snippets: Vec<SavedSnippet>) -> Result<Vec<SavedSnippet>, String> {
    store::save_snippets(&snippets)?;
    Ok(store::load_snippets())
}

#[tauri::command]
async fn export_results(
    grid: ResultSetGrid,
    path: String,
    format: String,
) -> Result<usize, String> {
    tokio::task::spawn_blocking(move || io_transfer::export_result_set(&grid, &path, &format))
        .await
        .map_err(|e| format!("Export task failed: {}", e))?
}

#[tauri::command]
async fn preview_import(path: String) -> Result<ImportPreview, String> {
    tokio::task::spawn_blocking(move || io_transfer::preview_import_file(&path))
        .await
        .map_err(|e| format!("Preview task failed: {}", e))?
}

#[tauri::command]
async fn run_import(
    profile: ConnectionProfile,
    database: String,
    schema: String,
    table: String,
    file_path: String,
    columns: Vec<ImportColumnSpec>,
    create_table: bool,
) -> Result<usize, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if !matches!(profile.engine, EngineKind::Fabric | EngineKind::SqlServer) {
        return Err("Direct TDS bulk import is supported on SQL Server / Fabric.".to_string());
    }
    let (_, rows) = tokio::task::spawn_blocking(move || io_transfer::read_import_file(&file_path))
        .await
        .map_err(|e| format!("File read failed: {}", e))??;

    mssql::bulk_import_table(
        &profile,
        &database,
        &schema,
        &table,
        &columns,
        &rows,
        create_table,
    )
    .await
}

#[tauri::command]
async fn dax_vertipaq(
    profile: ConnectionProfile,
    database: Option<String>,
    with_data_stats: Option<bool>,
    export_vpax_path: Option<String>,
) -> Result<streamline_dax::models::VertiPaqReport, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("VertiPaq Analyzer is only supported on Power BI / Semantic Model connections.".to_string());
    }
    let path = export_vpax_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(std::path::PathBuf::from);
    if let Some(ref p) = path {
        streamline_dax::safety::validate_vpax_output_path(p)?;
    }
    let opts = streamline_dax::models::VertiPaqOptions {
        read_stats_from_data: with_data_stats.unwrap_or(false),
        stats_column_batch_size: 25,
        sample_referential_integrity_violations: 5,
    };
    powerbi::analyze_vertipaq(&profile, database.as_deref(), &opts, path.as_deref()).await
}

#[tauri::command]
async fn dax_benchmark(
    profile: ConnectionProfile,
    database: Option<String>,
    query_name: Option<String>,
    query: String,
    cold_runs: Option<usize>,
    warm_runs: Option<usize>,
    collect_server_timings: Option<bool>,
) -> Result<streamline_dax::models::BenchmarkReport, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("DAX Benchmarking is only supported on Power BI / Semantic Model connections.".to_string());
    }
    let cfg = streamline_dax::models::BenchmarkConfig {
        cold_runs: cold_runs.unwrap_or(2).min(20),
        warm_runs: warm_runs.unwrap_or(3).min(20),
        collect_server_timings: collect_server_timings.unwrap_or(true),
        max_rows: 10_000,
    };
    powerbi::benchmark_query(
        &profile,
        database.as_deref(),
        query_name.as_deref().unwrap_or("Query"),
        &query,
        &cfg,
    )
    .await
}

#[tauri::command]
async fn dax_schema(
    profile: ConnectionProfile,
    database: String,
) -> Result<streamline_dax::models::ModelSchema, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("DAX Schema inspection is only supported on Power BI / Semantic Model connections.".to_string());
    }
    powerbi::load_schema(&profile, &database).await
}

#[tauri::command]
fn dax_format(query: String) -> String {
    powerbi::format_dax(&query)
}

#[tauri::command]
async fn dax_list_workspaces(
    profile: ConnectionProfile,
) -> Result<Vec<streamline_dax::rest_fallback::WorkspaceInfo>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("Workspace discovery is only supported on Power BI / Semantic Model connections.".to_string());
    }
    powerbi::list_workspaces(&profile).await
}

#[tauri::command]
fn dax_discover_local() -> Vec<streamline_dax::models::LocalPbiInstance> {
    powerbi::discover_local_desktop()
}

#[tauri::command]
async fn dax_refresh(
    profile: ConnectionProfile,
    database: Option<String>,
    refresh_type: Option<String>,
    tables: Option<Vec<String>>,
    confirm_write: Option<bool>,
) -> Result<streamline_dax::models::RefreshReceipt, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("Model refresh is only supported on Power BI / Semantic Model connections.".to_string());
    }
    if !confirm_write.unwrap_or(false) {
        return Err("Model refresh requires explicit confirm_write: true.".to_string());
    }
    powerbi::submit_refresh(
        &profile,
        database.as_deref(),
        refresh_type.as_deref().unwrap_or("automatic"),
        tables.as_deref().unwrap_or(&[]),
    )
    .await
}

#[tauri::command]
fn get_launch_args(state: State<'_, AppState>) -> LaunchArgs {
    state
        .launch_args
        .lock()
        .map(|g| g.clone())
        .unwrap_or(LaunchArgs {
            server: None,
            database: None,
            vpax_path: None,
        })
}

#[tauri::command]
async fn dax_import_vpax(path: String) -> Result<streamline_dax::models::VertiPaqReport, String> {
    tokio::task::spawn_blocking(move || powerbi::import_vpax(&path))
        .await
        .map_err(|e| format!("Failed reading .vpax file: {}", e))?
}

#[tauri::command]
async fn dax_all_queries_capture(
    state: State<'_, AppState>,
    profile: ConnectionProfile,
    database: Option<String>,
    duration_secs: Option<u64>,
    max_events: Option<usize>,
    filter_to_model: Option<bool>,
    clear_cache_on_start: Option<bool>,
) -> Result<Vec<streamline_dax::models::AllQueriesEvent>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("All Queries trace is only supported on Power BI / Semantic Model connections.".to_string());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = state
            .all_queries_cancel
            .lock()
            .map_err(|e| e.to_string())?;
        if let Some(prev) = guard.replace(cancel.clone()) {
            prev.store(true, Ordering::Release);
        }
    }
    let dur = duration_secs.unwrap_or(30).clamp(3, 90);
    let max_ev = max_events.unwrap_or(200).clamp(1, 2000);
    let filter = filter_to_model.unwrap_or(true);
    let clear_cache = clear_cache_on_start.unwrap_or(false);
    let res = powerbi::capture_all_queries(
        &profile,
        database.as_deref(),
        dur,
        max_ev,
        filter,
        clear_cache,
        cancel.clone(),
    )
    .await;
    if let Ok(mut guard) = state.all_queries_cancel.lock() {
        if guard.as_ref().map(|c| Arc::ptr_eq(c, &cancel)).unwrap_or(false) {
            *guard = None;
        }
    }
    res
}

#[tauri::command]
fn dax_all_queries_stop(state: State<'_, AppState>) -> bool {
    if let Ok(mut guard) = state.all_queries_cancel.lock() {
        if let Some(cancel) = guard.take() {
            cancel.store(true, Ordering::Release);
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn dax_export_data(
    profile: ConnectionProfile,
    database: Option<String>,
    tables: Vec<powerbi::DaxExportTableSpec>,
    format: String,
    output_dir: Option<String>,
    target_sql_profile: Option<ConnectionProfile>,
    target_sql_database: Option<String>,
    target_sql_schema: Option<String>,
    max_rows_per_table: Option<usize>,
    confirm_write: Option<bool>,
) -> Result<Vec<powerbi::DaxExportTableOutcome>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    let target_sql_profile = target_sql_profile.map(store::resolve_profile_for_use).transpose()?;
    if profile.engine != EngineKind::PowerBi {
        return Err("Export Data Wizard is only supported on Power BI / Semantic Model connections.".to_string());
    }
    if format.trim().eq_ignore_ascii_case("sql") && !confirm_write.unwrap_or(false) {
        return Err("Direct SQL / Fabric table export writes data and requires confirm_write: true.".to_string());
    }
    powerbi::export_model_tables(
        &profile,
        database.as_deref(),
        &tables,
        &format,
        output_dir.as_deref(),
        target_sql_profile.as_ref(),
        target_sql_database.as_deref(),
        target_sql_schema.as_deref(),
        max_rows_per_table,
    )
    .await
}

#[tauri::command]
async fn dax_diff_vpax(
    before_path: Option<String>,
    after_path: Option<String>,
    before_report: Option<streamline_dax::models::VertiPaqReport>,
    after_report: Option<streamline_dax::models::VertiPaqReport>,
) -> Result<streamline_dax::models::VpaxDiffReport, String> {
    tokio::task::spawn_blocking(move || {
        let before = match (before_report, before_path) {
            (Some(r), _) => r,
            (None, Some(p)) if !p.trim().is_empty() => powerbi::import_vpax(&p)?,
            _ => return Err("Provide a baseline .vpax file or report.".to_string()),
        };
        let after = match (after_report, after_path) {
            (Some(r), _) => r,
            (None, Some(p)) if !p.trim().is_empty() => powerbi::import_vpax(&p)?,
            _ => return Err("Provide a comparison .vpax file or report.".to_string()),
        };
        Ok(powerbi::diff_vpax_reports(&before, &after))
    })
    .await
    .map_err(|e| format!("VPAX diff task failed: {}", e))?
}

#[tauri::command]
async fn dax_bpa(
    profile: Option<ConnectionProfile>,
    database: Option<String>,
    vpax_path: Option<String>,
    tmdl_path: Option<String>,
    min_severity: Option<String>,
) -> Result<streamline_dax::models::BpaReport, String> {
    if let Some(ref ms) = min_severity {
        streamline_dax::bpa::validate_severity(ms)?;
    }
    if let Some(tp) = tmdl_path.filter(|s| !s.trim().is_empty()) {
        return tokio::task::spawn_blocking(move || powerbi::run_bpa_tmdl(&tp, min_severity.as_deref()))
            .await
            .map_err(|e| format!("BPA TMDL task failed: {}", e))?;
    }
    if let Some(vp) = vpax_path.filter(|s| !s.trim().is_empty()) {
        return tokio::task::spawn_blocking(move || powerbi::run_bpa_vpax(&vp, min_severity.as_deref()))
            .await
            .map_err(|e| format!("BPA VPAX task failed: {}", e))?;
    }
    let p = profile.ok_or("Provide a Power BI connection, .vpax file, or PBIP/TMDL folder.")?;
    let p = store::resolve_profile_for_use(p)?;
    if p.engine != EngineKind::PowerBi {
        return Err("Best Practice Analyzer is only supported on Power BI / Semantic Model connections.".to_string());
    }
    powerbi::run_bpa_live(&p, database.as_deref(), min_severity.as_deref()).await
}

#[tauri::command]
async fn dax_load_test(
    state: State<'_, AppState>,
    profile: ConnectionProfile,
    database: Option<String>,
    config: streamline_dax::models::LoadTestConfig,
    confirm_write: Option<bool>,
) -> Result<streamline_dax::models::LoadTestReport, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("Concurrent Load Tester is only supported on Power BI / Semantic Model connections.".to_string());
    }
    if config.clear_cache_before && !confirm_write.unwrap_or(false) {
        return Err("ClearCache before load test evicts shared model cache and requires confirm_write: true.".to_string());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut guard = state.load_test_cancel.lock().map_err(|e| e.to_string())?;
        if let Some(prev) = guard.replace(cancel.clone()) {
            prev.store(true, Ordering::Release);
        }
    }
    let res = powerbi::run_load_test(&profile, database.as_deref(), &config, cancel.clone()).await;
    if let Ok(mut guard) = state.load_test_cancel.lock() {
        if guard.as_ref().map(|c| Arc::ptr_eq(c, &cancel)).unwrap_or(false) {
            *guard = None;
        }
    }
    res
}

#[tauri::command]
fn dax_load_test_stop(state: State<'_, AppState>) -> bool {
    if let Ok(mut guard) = state.load_test_cancel.lock() {
        if let Some(cancel) = guard.take() {
            cancel.store(true, Ordering::Release);
            return true;
        }
    }
    false
}

#[tauri::command]
fn dax_extract_params(query: String) -> Vec<String> {
    powerbi::extract_dax_parameters(&query)
}

#[tauri::command]
fn dax_bind_params(
    query: String,
    parameters: Vec<streamline_dax::models::DaxParameterValue>,
) -> Result<String, String> {
    powerbi::bind_dax_parameters(&query, &parameters)
}

#[tauri::command]
async fn dax_measure_lineage(
    profile: Option<ConnectionProfile>,
    database: Option<String>,
    tmdl_path: Option<String>,
    focus_measure: Option<String>,
) -> Result<streamline_dax::models::MeasureLineageGraph, String> {
    if let Some(tp) = tmdl_path.filter(|s| !s.trim().is_empty()) {
        return tokio::task::spawn_blocking(move || {
            powerbi::measure_lineage_tmdl(&tp, focus_measure.as_deref())
        })
        .await
        .map_err(|e| format!("TMDL lineage task failed: {}", e))?;
    }
    let p = profile.ok_or("Provide a Power BI connection or PBIP/TMDL folder.")?;
    let p = store::resolve_profile_for_use(p)?;
    if p.engine != EngineKind::PowerBi {
        return Err("Measure Lineage is only supported on Power BI / Semantic Model connections.".to_string());
    }
    powerbi::measure_lineage_live(&p, database.as_deref(), focus_measure.as_deref()).await
}

#[derive(serde::Serialize)]
struct TmdlBundle {
    schema: streamline_dax::models::ModelSchema,
    vertipaq: streamline_dax::models::VertiPaqReport,
    bpa: streamline_dax::models::BpaReport,
    lineage: streamline_dax::models::MeasureLineageGraph,
}

#[tauri::command]
async fn dax_load_tmdl(path: String) -> Result<TmdlBundle, String> {
    tokio::task::spawn_blocking(move || {
        let (schema, vertipaq) = powerbi::load_tmdl(&path)?;
        let bpa = streamline_dax::DaxEngine::run_bpa(Some(&schema), Some(&vertipaq), "tmdl", None);
        let lineage = streamline_dax::DaxEngine::build_measure_lineage(&schema, None);
        Ok(TmdlBundle {
            schema,
            vertipaq,
            bpa,
            lineage,
        })
    })
    .await
    .map_err(|e| format!("TMDL load task failed: {}", e))?
}

#[tauri::command]
async fn dax_refresh_history(
    profile: ConnectionProfile,
    database: Option<String>,
    top: Option<usize>,
) -> Result<Vec<streamline_dax::models::RefreshHistoryEntry>, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    if profile.engine != EngineKind::PowerBi {
        return Err("Refresh History is only supported on Power BI / Semantic Model connections.".to_string());
    }
    powerbi::get_refresh_history(&profile, database.as_deref(), top.unwrap_or(20)).await
}

#[tauri::command]
async fn dax_export_html_report(
    report: streamline_dax::models::AuditHtmlReportInput,
    output_path: String,
) -> Result<u64, String> {
    tokio::task::spawn_blocking(move || powerbi::write_audit_html_report(&report, &output_path))
        .await
        .map_err(|e| format!("HTML report export failed: {}", e))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dax_e2e_lineage(
    state: State<'_, AppState>,
    tab_id: Option<String>,
    profile: Option<ConnectionProfile>,
    database: Option<String>,
    pbi_sources: Option<Vec<streamline_core::models::SqlLineageSource>>,
    tmdl_path: Option<String>,
    report_path: Option<String>,
    sql_profile: Option<ConnectionProfile>,
    sql_database: Option<String>,
    sql_sources: Option<Vec<streamline_core::models::SqlLineageSource>>,
    sql_max_objects: Option<usize>,
    focus_node: Option<String>,
    include_live_reports: Option<bool>,
    include_upstream_code: Option<bool>,
    force_refresh_cache: Option<bool>,
    repo_path: Option<String>,
    auto_attach_sql: Option<bool>,
) -> Result<streamline_dax::models::E2eLineageGraph, String> {
    if let Some(ref p) = profile {
        if p.engine != EngineKind::PowerBi {
            return Err("Semantic model connection must use the Power BI engine.".to_string());
        }
    }
    let mut resolved_pbi = pbi_sources.unwrap_or_default();
    for ps in &resolved_pbi {
        if ps.profile.engine != EngineKind::PowerBi {
            return Err(format!(
                "Power BI source '{}' must use the Power BI engine.",
                ps.profile.name
            ));
        }
    }
    if resolved_pbi.is_empty() {
        if let Some(p) = profile {
            let db = database
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| p.database.clone());
            resolved_pbi.push(streamline_core::models::SqlLineageSource {
                profile: p,
                database: db,
            });
        }
    }
    let mut sources = sql_sources.unwrap_or_default();
    if sources.is_empty() {
        if let Some(sp) = sql_profile {
            let db = sql_database
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| sp.database.clone());
            sources.push(streamline_core::models::SqlLineageSource {
                profile: sp,
                database: db,
            });
        }
    }
    let tab_id = tab_id.unwrap_or_default();
    let opts = streamline_core::models::E2eTraceOptions {
        include_live_reports: include_live_reports.unwrap_or(false),
        include_upstream_code: include_upstream_code.unwrap_or(false),
        force_refresh_cache: force_refresh_cache.unwrap_or(false),
        repo_path,
        auto_attach_sql: auto_attach_sql.unwrap_or(false),
    };
    let max_objs = sql_max_objects.unwrap_or(60);
    let run_id = state.next_run_id.fetch_add(1, Ordering::Relaxed);
    let handle = tokio::spawn(async move {
        for source in resolved_pbi.iter_mut().chain(sources.iter_mut()) {
            source.profile = store::resolve_profile_for_use(std::mem::take(&mut source.profile))?;
        }
        powerbi::build_e2e_lineage_with_options(
            &resolved_pbi,
            tmdl_path.as_deref(),
            report_path.as_deref(),
            &sources,
            max_objs,
            focus_node.as_deref(),
            &opts,
        )
        .await
    });
    state.active_traces.start(&tab_id, run_id, handle.abort_handle());
    let res = handle.await;
    state.active_traces.finish(&tab_id, run_id);
    match res {
        Ok(inner) => inner,
        Err(je) if je.is_cancelled() => Err("Trace cancelled.".to_string()),
        Err(je) => Err(format!("E2E trace task failed: {}", je)),
    }
}

#[tauri::command]
fn cancel_e2e_trace(state: State<'_, AppState>, tab_id: Option<String>) -> bool {
    state.active_traces.cancel(tab_id.as_deref().unwrap_or_default())
}

#[tauri::command]
async fn dax_export_e2e_html_pack(
    graph: streamline_dax::models::E2eLineageGraph,
    output_path: String,
) -> Result<u64, String> {
    tokio::task::spawn_blocking(move || powerbi::write_e2e_lineage_html_pack(&graph, &output_path))
        .await
        .map_err(|e| format!("HTML lineage pack export failed: {}", e))?
}

#[tauri::command]
async fn dax_preview_measure_edit(
    profile: Option<ConnectionProfile>,
    database: Option<String>,
    tmdl_path: Option<String>,
    spec: streamline_dax::models::MeasureEditSpec,
) -> Result<streamline_dax::models::MeasureEditPreview, String> {
    let profile = profile.map(store::resolve_profile_for_use).transpose()?;
    if let Some(ref p) = profile {
        if p.engine != EngineKind::PowerBi {
            return Err("Measure authoring requires a Power BI connection or local PBIP/TMDL folder.".to_string());
        }
    }
    powerbi::preview_measure_edit(profile.as_ref(), database.as_deref(), tmdl_path.as_deref(), &spec).await
}

#[tauri::command]
async fn dax_apply_measure_edit(
    profile: Option<ConnectionProfile>,
    database: Option<String>,
    tmdl_path: Option<String>,
    spec: streamline_dax::models::MeasureEditSpec,
) -> Result<streamline_dax::models::MeasureEditApplyResult, String> {
    let profile = profile.map(store::resolve_profile_for_use).transpose()?;
    if let Some(ref p) = profile {
        if p.engine != EngineKind::PowerBi {
            return Err("Measure authoring requires a Power BI connection or local PBIP/TMDL folder.".to_string());
        }
    }
    powerbi::apply_measure_edit(profile.as_ref(), database.as_deref(), tmdl_path.as_deref(), &spec).await
}

#[tauri::command]
async fn dax_save_snapshot(
    profile: Option<ConnectionProfile>,
    database: Option<String>,
    tmdl_path: Option<String>,
) -> Result<streamline_core::snapshots::ModelDriftSnapshot, String> {
    let profile = profile.map(store::resolve_profile_for_use).transpose()?;
    powerbi::capture_and_save_snapshot(profile.as_ref(), database.as_deref(), tmdl_path.as_deref()).await
}

#[tauri::command]
fn dax_list_snapshots(
    model_filter: Option<String>,
) -> Result<Vec<streamline_core::snapshots::ModelDriftSnapshot>, String> {
    streamline_core::snapshots::list_snapshots(model_filter.as_deref())
}

#[tauri::command]
fn dax_diff_snapshots(
    before_id: String,
    after_id: String,
) -> Result<streamline_core::snapshots::ModelDriftDiff, String> {
    let b = streamline_core::snapshots::load_snapshot_by_id(&before_id)?;
    let a = streamline_core::snapshots::load_snapshot_by_id(&after_id)?;
    Ok(streamline_core::snapshots::diff_snapshots(&b, &a))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn dax_ci_gate(
    tmdl_path: String,
    report_path: Option<String>,
    repo_path: Option<String>,
    before_vpax: Option<String>,
    after_vpax: Option<String>,
    focus_node: Option<String>,
    config: Option<streamline_dax::models::CiGateConfig>,
) -> Result<streamline_dax::models::CiGateReport, String> {
    tokio::task::spawn_blocking(move || {
        streamline_dax::ci_gate::evaluate_ci_gate(
            std::path::Path::new(&tmdl_path),
            report_path.as_deref().filter(|s| !s.trim().is_empty()).map(std::path::Path::new),
            repo_path.as_deref().filter(|s| !s.trim().is_empty()).map(std::path::Path::new),
            before_vpax.as_deref().filter(|s| !s.trim().is_empty()).map(std::path::Path::new),
            after_vpax.as_deref().filter(|s| !s.trim().is_empty()).map(std::path::Path::new),
            focus_node.as_deref(),
            &config.unwrap_or_default(),
        )
    })
    .await
    .map_err(|e| format!("CI gate task failed: {}", e))?
}

#[tauri::command]
async fn check_app_update() -> Result<streamline_core::updater::AppUpdateInfo, String> {
    streamline_core::updater::check_for_update(env!("CARGO_PKG_VERSION")).await
}

#[tauri::command]
async fn download_and_open_update(asset_url: String, asset_name: String) -> Result<String, String> {
    streamline_core::updater::download_and_open_installer(&asset_url, &asset_name).await
}

#[tauri::command]
fn open_release_page(url: String) -> Result<(), String> {
    streamline_core::updater::open_release_page(&url)
}

#[tauri::command]
fn get_explorer_order() -> Result<streamline_core::models::ExplorerOrder, String> {
    store::try_load_explorer_order()
}

#[tauri::command]
fn save_explorer_order(
    order: streamline_core::models::ExplorerOrder,
) -> Result<streamline_core::models::ExplorerOrder, String> {
    store::save_explorer_order(&order)
}

#[tauri::command]
fn rename_connection_group(
    old_group: String,
    new_group: String,
) -> Result<(Vec<ConnectionProfile>, streamline_core::models::ExplorerOrder), String> {
    store::rename_connection_group(&old_group, &new_group)
}

#[tauri::command]
fn move_connection_with_order(
    conn_id: String,
    target_group: String,
    before_conn_id: Option<String>,
) -> Result<(Vec<ConnectionProfile>, streamline_core::models::ExplorerOrder), String> {
    store::move_connection_with_order(&conn_id, &target_group, before_conn_id.as_deref())
}

#[tauri::command]
async fn reauthenticate_connection(profile: ConnectionProfile) -> Result<String, String> {
    let profile = store::resolve_profile_for_use(profile)?;
    dispatcher::reauthenticate_connection(&profile).await
}

#[tauri::command]
fn open_website() -> Result<(), String> {
    streamline_core::platform::open_https_url(
        "https://www.streamlineanalytics.ai/streamline-studio",
        Some("www.streamlineanalytics.ai"),
    )
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            active_queries: TabJobs::default(),
            next_run_id: AtomicU64::new(1),
            all_queries_cancel: Mutex::new(None),
            load_test_cancel: Mutex::new(None),
            active_traces: TabJobs::default(),
            launch_args: Mutex::new(parse_launch_args()),
        })
        .invoke_handler(tauri::generate_handler![
            get_connections,
            get_explorer_order,
            save_explorer_order,
            rename_connection_group,
            move_connection_with_order,
            reauthenticate_connection,
            get_launch_args,
            save_connection,
            delete_connection,
            test_connection,
            list_databases,
            list_objects,
            list_fabric_workspace_items,
            list_explorer_workspace_items,
            list_fabric_workspace_choices,
            list_columns,
            script_object,
            execute_query,
            cancel_query,
            entra_sso_login,
            google_sso_login,
            refresh_azure_token,
            azure_cli_login,
            aws_native_sso_login,
            aws_sso_login,
            databricks_cli_login,
            list_activity,
            kill_session,
            read_sql_file,
            write_sql_file,
            get_ai_config,
            save_ai_config,
            test_ai_connection,
            ai_generate_sql,
            profile_grid,
            profile_table,
            compare_tables,
            build_er_lineage,
            run_federated_query,
            get_snippets,
            save_snippets,
            export_results,
            preview_import,
            run_import,
            dax_vertipaq,
            dax_benchmark,
            dax_schema,
            dax_format,
            dax_list_workspaces,
            dax_discover_local,
            dax_refresh,
            dax_import_vpax,
            dax_all_queries_capture,
            dax_all_queries_stop,
            dax_export_data,
            dax_diff_vpax,
            dax_bpa,
            dax_load_test,
            dax_load_test_stop,
            dax_extract_params,
            dax_bind_params,
            dax_measure_lineage,
            dax_load_tmdl,
            dax_refresh_history,
            dax_export_html_report,
            dax_e2e_lineage,
            cancel_e2e_trace,
            dax_export_e2e_html_pack,
            dax_preview_measure_edit,
            dax_apply_measure_edit,
            dax_save_snapshot,
            dax_list_snapshots,
            dax_diff_snapshots,
            dax_ci_gate,
            check_app_update,
            download_and_open_update,
            open_release_page,
            open_website,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Streamline Studio")
        .run(|app_handle, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = event {
                for url in urls {
                    if let Ok(path) = url.to_file_path() {
                        if path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("vpax"))
                            .unwrap_or(false)
                        {
                            let p = path.to_string_lossy().to_string();
                            if let Some(st) = app_handle.try_state::<AppState>() {
                                if let Ok(mut guard) = st.launch_args.lock() {
                                    guard.vpax_path = Some(p.clone());
                                }
                            }
                            if let Some(win) = app_handle.get_webview_window("main") {
                                let _ = win.unminimize();
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                            let _ = app_handle.emit("open-vpax", p);
                            break;
                        }
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app_handle, event);
        });
}
