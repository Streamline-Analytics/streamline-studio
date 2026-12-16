pub mod ai;
pub mod athena;
pub mod aws_sso;
pub mod databricks;
pub mod entra_sso;
pub mod io_transfer;
pub mod models;
pub mod mssql;
pub mod snowflake;
pub mod store;

use models::*;
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::State;
use tokio::task::AbortHandle;

pub struct AppState {
    pub active_queries: Mutex<HashMap<String, AbortHandle>>,
}

#[tauri::command]
fn get_connections() -> Vec<ConnectionProfile> {
    store::load_connections()
}

#[tauri::command]
fn save_connection(mut profile: ConnectionProfile) -> Result<Vec<ConnectionProfile>, String> {
    if profile.id.trim().is_empty() {
        profile.id = uuid::Uuid::new_v4().to_string();
    }
    let mut all = store::load_connections();
    if let Some(existing) = all.iter_mut().find(|c| c.id == profile.id) {
        *existing = profile;
    } else {
        all.push(profile);
    }
    store::save_connections(&all)?;
    Ok(all)
}

#[tauri::command]
fn delete_connection(id: String) -> Result<Vec<ConnectionProfile>, String> {
    entra_sso::clear_cached_token(&id);
    aws_sso::clear_cached_credentials(&id);
    snowflake::clear_session_cache(&id);
    store::delete_secrets(&id);
    let mut all = store::load_connections();
    all.retain(|c| c.id != id);
    store::save_connections(&all)?;
    Ok(all)
}

#[tauri::command]
async fn test_connection(profile: ConnectionProfile) -> Result<String, String> {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::test_connection(&profile).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::test_connection(&profile))
            .await
            .map_err(|e| format!("Athena task panicked: {}", e))?,
        EngineKind::Snowflake => snowflake::test_connection(&profile).await,
        EngineKind::Databricks => databricks::test_connection(&profile).await,
    }
}

#[tauri::command]
async fn list_databases(profile: ConnectionProfile) -> Result<Vec<String>, String> {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::list_databases(&profile).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::list_databases(&profile))
            .await
            .map_err(|e| format!("Athena task panicked: {}", e))?,
        EngineKind::Snowflake => snowflake::list_databases(&profile).await,
        EngineKind::Databricks => databricks::list_databases(&profile).await,
    }
}

#[tauri::command]
async fn list_objects(profile: ConnectionProfile, database: String) -> Result<Vec<ObjectItem>, String> {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::list_objects(&profile, &database).await,
        EngineKind::Athena => {
            tokio::task::spawn_blocking(move || athena::list_objects(&profile, &database))
                .await
                .map_err(|e| format!("Athena task panicked: {}", e))?
        }
        EngineKind::Snowflake => snowflake::list_objects(&profile, &database).await,
        EngineKind::Databricks => databricks::list_objects(&profile, &database).await,
    }
}

#[tauri::command]
async fn list_columns(
    profile: ConnectionProfile,
    database: String,
    schema: String,
    table: String,
) -> Result<Vec<ColumnItem>, String> {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => {
            mssql::list_columns(&profile, &database, &schema, &table).await
        }
        EngineKind::Athena => {
            tokio::task::spawn_blocking(move || athena::list_columns(&profile, &database, &table))
                .await
                .map_err(|e| format!("Athena task panicked: {}", e))?
        }
        EngineKind::Snowflake => snowflake::list_columns(&profile, &database, &schema, &table).await,
        EngineKind::Databricks => databricks::list_columns(&profile, &database, &table).await,
    }
}

#[tauri::command]
async fn script_object(
    profile: ConnectionProfile,
    database: String,
    schema: String,
    name: String,
    kind: String,
) -> Result<String, String> {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => {
            mssql::script_object(&profile, &database, &schema, &name, &kind).await
        }
        EngineKind::Athena => {
            tokio::task::spawn_blocking(move || athena::script_object(&profile, &database, &name, &kind))
                .await
                .map_err(|e| format!("Athena task panicked: {}", e))?
        }
        EngineKind::Snowflake => snowflake::script_object(&profile, &database, &schema, &name, &kind).await,
        EngineKind::Databricks => databricks::script_object(&profile, &database, &name, &kind).await,
    }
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
    let max_r = max_rows.unwrap_or(50_000);
    let est_plan = estimated_plan.unwrap_or(false);
    let act_plan = actual_plan.unwrap_or(false);

    let handle = tokio::spawn(async move {
        match profile.engine {
            EngineKind::Fabric | EngineKind::SqlServer => {
                mssql::execute_query(&profile, database.as_deref(), &sql, max_r, est_plan, act_plan).await
            }
            EngineKind::Athena => tokio::task::spawn_blocking(move || {
                athena::execute_query(&profile, database.as_deref(), &sql, max_r, est_plan, act_plan)
            })
            .await
            .map_err(|e| format!("Athena task panicked: {}", e))?,
            EngineKind::Snowflake => {
                snowflake::execute_query(&profile, database.as_deref(), &sql, max_r, est_plan, act_plan).await
            }
            EngineKind::Databricks => {
                databricks::execute_query(&profile, database.as_deref(), &sql, max_r, est_plan, act_plan).await
            }
        }
    });

    {
        let mut map = state.active_queries.lock().unwrap();
        map.insert(tab_id.clone(), handle.abort_handle());
    }

    let result = handle.await;
    {
        let mut map = state.active_queries.lock().unwrap();
        map.remove(&tab_id);
    }

    match result {
        Ok(res) => res,
        Err(e) if e.is_cancelled() => Err("Query cancelled by user.".to_string()),
        Err(e) => Err(format!("Query execution panicked: {}", e)),
    }
}

#[tauri::command]
fn cancel_query(state: State<'_, AppState>, tab_id: String) -> bool {
    let mut map = state.active_queries.lock().unwrap();
    if let Some(h) = map.remove(&tab_id) {
        h.abort();
        true
    } else {
        false
    }
}

#[tauri::command]
async fn entra_sso_login(profile: ConnectionProfile) -> Result<String, String> {
    let (scope, tag, label) = match profile.engine {
        EngineKind::Databricks => (
            entra_sso::SCOPE_DATABRICKS,
            entra_sso::TAG_DATABRICKS,
            "Azure Databricks",
        ),
        _ => (
            entra_sso::SCOPE_SQL,
            entra_sso::TAG_SQL,
            "Microsoft Fabric / Azure SQL",
        ),
    };
    entra_sso::clear_cached_token(&profile.id);
    let _ = entra_sso::interactive_sign_in(
        &profile.id,
        &profile.tenant_id,
        &profile.username,
        scope,
        tag,
        true,
    )
    .await?;
    Ok(format!("Microsoft Entra ID SSO sign-in succeeded ({})", label))
}

#[tauri::command]
fn refresh_azure_token() -> Result<String, String> {
    mssql::clear_azure_token_cache();
    let _ = mssql::fetch_azure_cli_token()?;
    Ok("Azure Entra ID token refreshed via Azure CLI.".to_string())
}

#[tauri::command]
async fn azure_cli_login() -> Result<String, String> {
    tokio::task::spawn_blocking(|| {
        let candidates = ["az", "/opt/homebrew/bin/az", "/usr/local/bin/az", "/usr/bin/az"];
        let mut last_err = String::new();
        for bin in candidates {
            match std::process::Command::new(bin)
                .args(["login"])
                .output()
            {
                Ok(out) if out.status.success() => {
                    mssql::clear_azure_token_cache();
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
        let candidates = [
            "aws",
            "/opt/homebrew/bin/aws",
            "/usr/local/bin/aws",
            "/usr/bin/aws",
        ];
        let mut last_err = String::new();
        for bin in candidates {
            match std::process::Command::new(bin)
                .args(["sso", "login", "--profile", &profile])
                .output()
            {
                Ok(out) if out.status.success() => {
                    return Ok(format!("AWS SSO login succeeded for profile '{}'", profile));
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
        Err(format!("AWS SSO login failed for '{}': {}", profile, last_err))
    })
    .await
    .map_err(|e| format!("AWS SSO login task failed: {}", e))?
}

#[tauri::command]
async fn databricks_cli_login(host: String) -> Result<String, String> {
    let h = host.trim().to_string();
    let candidate = if h.starts_with("http://") || h.starts_with("https://") {
        h
    } else {
        format!("https://{}", h)
    };
    let parsed = url::Url::parse(&candidate)
        .map_err(|_| "Invalid Databricks workspace host URL.".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Databricks CLI login requires an HTTPS workspace host.".to_string());
    }
    let url = parsed.as_str().trim_end_matches('/').to_string();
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
                .args(["auth", "login", "--host", &url])
                .output()
            {
                Ok(out) if out.status.success() => {
                    return Ok(format!("Databricks OAuth login succeeded for {}", url));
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
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => {
            mssql::list_activity(&profile, database.as_deref()).await
        }
        EngineKind::Snowflake => snowflake::list_activity(&profile).await,
        EngineKind::Databricks => databricks::list_activity(&profile).await,
        EngineKind::Athena => tokio::task::spawn_blocking(move || athena::list_activity(&profile))
            .await
            .map_err(|e| format!("Athena activity task panicked: {}", e))?,
    }
}

#[tauri::command]
async fn kill_session(profile: ConnectionProfile, session_id: String) -> Result<String, String> {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => mssql::kill_session(&profile, &session_id).await,
        EngineKind::Snowflake => snowflake::kill_session(&profile, &session_id).await,
        EngineKind::Databricks => databricks::kill_session(&profile, &session_id).await,
        EngineKind::Athena => {
            tokio::task::spawn_blocking(move || athena::kill_session(&profile, &session_id))
                .await
                .map_err(|e| format!("Athena stop query task panicked: {}", e))?
        }
    }
}

#[tauri::command]
fn read_sql_file(path: String) -> Result<String, String> {
    let meta = std::fs::metadata(&path).map_err(|e| format!("Cannot read file: {}", e))?;
    if meta.len() > 20 * 1024 * 1024 {
        return Err("SQL file exceeds 20 MB limit.".into());
    }
    std::fs::read_to_string(&path).map_err(|e| format!("Failed reading file: {}", e))
}

#[tauri::command]
fn write_sql_file(path: String, content: String) -> Result<(), String> {
    std::fs::write(&path, content).map_err(|e| format!("Failed saving file: {}", e))
}

#[tauri::command]
fn get_ai_config() -> ai::AiConfig {
    ai::load_config()
}

#[tauri::command]
fn save_ai_config(config: ai::AiConfig) -> Result<ai::AiConfig, String> {
    ai::save_config(&config)?;
    Ok(ai::load_config())
}

#[tauri::command]
async fn test_ai_connection(config: ai::AiConfig) -> Result<String, String> {
    ai::test_connection(&config).await
}

#[tauri::command]
async fn ai_generate_sql(req: ai::AiSqlRequest) -> Result<ai::AiSqlResponse, String> {
    let cfg = ai::load_config();
    ai::generate_sql(&cfg, &req).await
}

#[tauri::command]
async fn export_results(grid: ResultSetGrid, path: String, format: String) -> Result<usize, String> {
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
    if !matches!(profile.engine, EngineKind::Fabric | EngineKind::SqlServer) {
        return Err("Direct TDS bulk import is supported on SQL Server / Fabric.".to_string());
    }
    let (_, rows) = tokio::task::spawn_blocking(move || io_transfer::read_import_file(&file_path))
        .await
        .map_err(|e| format!("File read failed: {}", e))??;

    mssql::bulk_import_table(&profile, &database, &schema, &table, &columns, &rows, create_table).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState {
            active_queries: Mutex::new(HashMap::new()),
        })
        .invoke_handler(tauri::generate_handler![
            get_connections,
            save_connection,
            delete_connection,
            test_connection,
            list_databases,
            list_objects,
            list_columns,
            script_object,
            execute_query,
            cancel_query,
            entra_sso_login,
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
            export_results,
            preview_import,
            run_import,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Streamline Studio");
}
