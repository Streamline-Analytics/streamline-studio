//! Pure-Rust async TDS 7.4 client for SQL Server, Azure SQL, and Microsoft Fabric Lakehouse / Warehouse.

use base64::Engine as _;
use crate::models::*;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tiberius::{AuthMethod, Client, ColumnData, Config, EncryptionLevel, QueryItem, TokenRow};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type TdsClient = Client<Compat<TcpStream>>;

static AZ_TOKEN_CACHE: Mutex<Option<(String, Instant)>> = Mutex::new(None);

/// Inspect an unverified JWT payload's `exp` claim to detect expired or soon-expiring
/// cached access tokens (e.g. when `az account get-access-token` returned an already-aged token).
pub(crate) fn jwt_expires_within(token: &str, margin_secs: u64) -> bool {
    let mut parts = token.split('.');
    let _hdr = parts.next();
    let payload_b64 = match parts.next() {
        Some(p) if !p.is_empty() => p,
        _ => return false,
    };
    let bytes = match base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload_b64) {
        Ok(b) => b,
        Err(_) => return false,
    };
    let val: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let exp = match val.get("exp").and_then(|v| v.as_u64()) {
        Some(e) => e,
        None => return false,
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    now.saturating_add(margin_secs) >= exp
}

/// Fetch an Entra ID access token for `https://database.windows.net/` via Azure CLI,
/// cached in memory until 3 minutes before the JWT's actual `exp` (capped at 40 minutes).
pub fn fetch_azure_cli_token() -> Result<String, String> {
    if let Ok(guard) = AZ_TOKEN_CACHE.lock() {
        if let Some((ref tok, fetched)) = *guard {
            if fetched.elapsed() < Duration::from_secs(40 * 60) && !jwt_expires_within(tok, 180) {
                return Ok(tok.clone());
            }
        }
    }

    // Locate `az` across Windows (`az.cmd` + MSI paths), macOS Homebrew, and Linux
    let az_candidates = crate::platform::cli_candidates("az");
    let mut last_err = String::new();
    for bin in &az_candidates {
        match crate::platform::run_cli_output(
            bin,
            &[
                "account",
                "get-access-token",
                "--resource",
                "https://database.windows.net/",
                "--query",
                "accessToken",
                "-o",
                "tsv",
            ],
        ) {
            Ok(out) if out.status.success() => {
                let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if tok.is_empty() {
                    return Err("Azure CLI returned an empty token. Run `az login`.".to_string());
                }
                if let Ok(mut guard) = AZ_TOKEN_CACHE.lock() {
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
        "Failed to get Azure Entra ID token via `az` CLI: {}. Run `az login` in Terminal first.",
        last_err
    ))
}

pub fn clear_azure_token_cache() {
    if let Ok(mut guard) = AZ_TOKEN_CACHE.lock() {
        *guard = None;
    }
}

async fn build_tds_auth(profile: &ConnectionProfile) -> Result<AuthMethod, String> {
    match profile.auth_mode {
        AuthMode::EntraSso => {
            let token = crate::entra_sso::get_access_token_for_group(
                &profile.id,
                &profile.group,
                &profile.tenant_id,
                &profile.username,
                crate::entra_sso::SCOPE_SQL,
                crate::entra_sso::TAG_SQL,
            )
            .await?;
            Ok(AuthMethod::AADToken(token))
        }
        AuthMode::AzureCli => {
            let token = tokio::task::spawn_blocking(fetch_azure_cli_token)
                .await
                .map_err(|e| format!("Token task failed: {}", e))??;
            crate::headless_azure::check_token(profile, &token)?;
            Ok(AuthMethod::AADToken(token))
        }
        AuthMode::AccessToken => {
            if profile.access_token.trim().is_empty() {
                return Err("Entra ID access token is empty".to_string());
            }
            Ok(AuthMethod::AADToken(profile.access_token.trim().to_string()))
        }
        AuthMode::SqlAuth => Ok(AuthMethod::sql_server(
            profile.username.trim(),
            &profile.password,
        )),
        _ => Err("Invalid authentication mode for SQL Server / Fabric".to_string()),
    }
}

fn is_tds_token_auth_error(err: &tiberius::error::Error) -> bool {
    let s = err.to_string();
    s.contains("18456") || s.to_ascii_lowercase().contains("authentication failed")
}

async fn connect_tds(profile: &ConnectionProfile, db_override: Option<&str>) -> Result<TdsClient, String> {
    let base_host = profile.host.trim();
    if base_host.is_empty() {
        return Err("Server hostname is required".to_string());
    }
    let base_port = if profile.port == 0 { 1433 } else { profile.port };
    let db = db_override
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim())
        .to_string();

    let can_refresh_token = matches!(profile.auth_mode, AuthMode::EntraSso | AuthMode::AzureCli);

    for auth_attempt in 0..2 {
        let auth = build_tds_auth(profile).await?;
        let mut cur_host = base_host.to_string();
        let mut cur_port = base_port;
        let mut allow_unencrypted_fallback = false;
        let mut retry_with_fresh_token = false;

        // Follow up to 3 TDS Routing redirects (used by Microsoft Fabric Lakehouse / DW & Azure SQL Gateways)
        for attempt in 0..5 {
            let mut config = Config::new();
            // Fabric routing strings look like `node.pbidedicated.windows.net\INSTANCE-dw`.
            // TCP connects to the hostname before `\`, while LOGIN7.ServerName preserves the full routed string.
            let tcp_host = cur_host.split('\\').next().unwrap_or(&cur_host).trim();
            config.host(&cur_host);
            config.port(cur_port);
            config.application_name("Streamline Studio");
            if !db.is_empty() {
                config.database(&db);
            }
            if allow_unencrypted_fallback {
                config.encryption(EncryptionLevel::NotSupported);
            } else {
                config.encryption(EncryptionLevel::Required);
            }
            // Only bypass cert hostname match for post-routing Fabric/Azure `host\instance` redirects;
            // initial connection always strictly verifies TLS unless explicitly opted in.
            let host_low = tcp_host.to_ascii_lowercase();
            let is_ms_fabric_or_azure = host_low.ends_with(".fabric.microsoft.com")
                || host_low.ends_with(".database.windows.net")
                || host_low.ends_with(".sql.azuresynapse.net")
                || host_low.ends_with(".pbidedicated.windows.net");
            if profile.trust_server_certificate
                || (attempt > 0 && cur_host.contains('\\') && is_ms_fabric_or_azure)
            {
                config.trust_cert();
            }
            config.authentication(auth.clone());

            let addr = format!("{}:{}", tcp_host, cur_port);
            let tcp = tokio::time::timeout(Duration::from_secs(20), TcpStream::connect(&addr))
                .await
                .map_err(|_| format!("TCP connection to {} timed out after 20s", addr))?
                .map_err(|e| format!("TCP connect to {} failed: {}", addr, e))?;
            tcp.set_nodelay(true).ok();

            match Client::connect(config, tcp.compat_write()).await {
                Ok(client) => return Ok(client),
                Err(tiberius::error::Error::Routing { host, port }) => {
                    cur_host = host;
                    cur_port = port;
                    continue;
                }
                Err(e)
                    if !allow_unencrypted_fallback
                        && profile.engine == EngineKind::SqlServer
                        && profile.trust_server_certificate
                        && e.to_string().contains("TLS") =>
                {
                    // Local/on-prem SQL Server instances with legacy self-signed certs can be rejected by macOS Security.framework.
                    // When the user explicitly opted into TrustServerCertificate on SQL Server, retry with EncryptionLevel::NotSupported.
                    allow_unencrypted_fallback = true;
                    continue;
                }
                Err(e) if auth_attempt == 0 && can_refresh_token && is_tds_token_auth_error(&e) => {
                    // Token may have been rejected (SQL Error 18456) because an MSAL/cached token expired
                    // or was revoked. Clear the in-memory cache and retry once with a fresh token.
                    match profile.auth_mode {
                        AuthMode::AzureCli => clear_azure_token_cache(),
                        AuthMode::EntraSso => crate::entra_sso::clear_cached_token_for_group(
                            &profile.id,
                            &profile.group,
                            &profile.tenant_id,
                            &profile.username,
                            crate::entra_sso::TAG_SQL,
                        ),
                        _ => {}
                    }
                    retry_with_fresh_token = true;
                    break;
                }
                Err(e) => return Err(format!("TDS login to {} failed: {}", tcp_host, e)),
            }
        }

        if retry_with_fresh_token {
            continue;
        }
        return Err(format!("Too many TDS routing redirects connecting to {}", base_host));
    }

    Err(format!("TDS login to {} failed after refreshing Entra ID token", base_host))
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let mut client = connect_tds(profile, None).await?;
    let stream = client
        .simple_query("SELECT @@VERSION AS ver, DB_NAME() AS db")
        .await
        .map_err(|e| format!("Test query failed: {}", e))?;
    let rows = stream
        .into_first_result()
        .await
        .map_err(|e| format!("Failed reading test query result: {}", e))?;
    if let Some(row) = rows.first() {
        let ver = format_col_data(row.try_get::<&str, _>(0).ok().flatten().map(|s| ColumnData::String(Some(s.into()))).as_ref())
            .unwrap_or_else(|| "SQL Server".to_string());
        let first_line = ver.lines().next().unwrap_or(&ver).to_string();
        let db = row
            .try_get::<&str, _>(1)
            .ok()
            .flatten()
            .unwrap_or(&profile.database);
        Ok(format!("Connected to {} (DB: {})", first_line, db))
    } else {
        Ok("Connected successfully".to_string())
    }
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let mut client = connect_tds(profile, None).await?;
    let res = client
        .simple_query("SELECT name FROM sys.databases WHERE state = 0 ORDER BY name")
        .await;
    match res {
        Ok(stream) => {
            if let Ok(rows) = stream.into_first_result().await {
                let dbs: Vec<String> = rows
                    .iter()
                    .filter_map(|r| r.try_get::<&str, _>(0).ok().flatten().map(|s| s.to_string()))
                    .collect();
                if !dbs.is_empty() {
                    return Ok(dbs);
                }
            }
        }
        Err(_) => {}
    }
    if !profile.database.is_empty() {
        Ok(vec![profile.database.clone()])
    } else {
        Ok(vec!["master".to_string()])
    }
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<Vec<ObjectItem>, String> {
    let mut client = connect_tds(profile, Some(database)).await?;
    let mut items = Vec::new();

    // Tables & Views
    let q_tables = "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES ORDER BY TABLE_SCHEMA, TABLE_TYPE, TABLE_NAME";
    // A failed metadata request is not an empty catalog. In particular, the
    // explorer needs the original auth error to offer Sign In & Retry.
    let table_rows = client
        .simple_query(q_tables)
        .await
        .map_err(|e| format!("Could not list tables and views in '{database}': {e}"))?
        .into_first_result()
        .await
        .map_err(|e| format!("Could not read tables and views in '{database}': {e}"))?;
    for r in table_rows {
        let schema = r.try_get::<&str, _>(0).ok().flatten().unwrap_or("dbo").to_string();
        let name = r.try_get::<&str, _>(1).ok().flatten().unwrap_or_default().to_string();
        let raw_t = r.try_get::<&str, _>(2).ok().flatten().unwrap_or("BASE TABLE");
        let kind = if raw_t.contains("VIEW") { "VIEW" } else { "TABLE" }.to_string();
        if !name.is_empty() {
            items.push(ObjectItem { schema, name, kind });
        }
    }

    // Stored Procedures & Functions
    let q_routines = "SELECT s.name AS schema_name, o.name AS obj_name, o.type FROM sys.objects o INNER JOIN sys.schemas s ON o.schema_id = s.schema_id WHERE o.type IN ('P','FN','IF','TF') AND o.is_ms_shipped = 0 ORDER BY s.name, o.type, o.name";
    if let Ok(stream) = client.simple_query(q_routines).await {
        if let Ok(rows) = stream.into_first_result().await {
            for r in rows {
                let schema = r.try_get::<&str, _>(0).ok().flatten().unwrap_or("dbo").to_string();
                let name = r.try_get::<&str, _>(1).ok().flatten().unwrap_or_default().to_string();
                let t = r.try_get::<&str, _>(2).ok().flatten().unwrap_or("P").trim();
                let kind = if t == "P" { "PROCEDURE" } else { "FUNCTION" }.to_string();
                if !name.is_empty() {
                    items.push(ObjectItem { schema, name, kind });
                }
            }
        }
    }

    Ok(items)
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let mut client = connect_tds(profile, Some(database)).await?;
    let mut pk_cols: HashMap<String, bool> = HashMap::new();

    let pk_sql = format!(
        "SELECT kcu.COLUMN_NAME FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
         INNER JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE kcu ON tc.CONSTRAINT_NAME = kcu.CONSTRAINT_NAME AND tc.TABLE_SCHEMA = kcu.TABLE_SCHEMA \
         WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' AND tc.TABLE_SCHEMA = '{}' AND tc.TABLE_NAME = '{}'",
        escape_sql_str(schema),
        escape_sql_str(table)
    );
    if let Ok(stream) = client.simple_query(&pk_sql).await {
        if let Ok(rows) = stream.into_first_result().await {
            for r in rows {
                if let Some(c) = r.try_get::<&str, _>(0).ok().flatten() {
                    pk_cols.insert(c.to_string(), true);
                }
            }
        }
    }

    let col_sql = format!(
        "SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE, CHARACTER_MAXIMUM_LENGTH, NUMERIC_PRECISION, NUMERIC_SCALE \
         FROM INFORMATION_SCHEMA.COLUMNS \
         WHERE TABLE_SCHEMA = '{}' AND TABLE_NAME = '{}' \
         ORDER BY ORDINAL_POSITION",
        escape_sql_str(schema),
        escape_sql_str(table)
    );
    let stream = client
        .simple_query(&col_sql)
        .await
        .map_err(|e| format!("Failed listing columns: {}", e))?;
    let rows = stream
        .into_first_result()
        .await
        .map_err(|e| format!("Failed reading columns: {}", e))?;

    let mut cols = Vec::with_capacity(rows.len());
    for r in rows {
        let name = r.try_get::<&str, _>(0).ok().flatten().unwrap_or_default().to_string();
        let base_type = r.try_get::<&str, _>(1).ok().flatten().unwrap_or("varchar");
        let nullable = r.try_get::<&str, _>(2).ok().flatten().unwrap_or("YES") == "YES";
        let max_len = r.try_get::<i32, _>(3).ok().flatten();
        let prec = r.try_get::<u8, _>(4).ok().flatten();
        let scale = r.try_get::<i32, _>(5).ok().flatten();

        let data_type = match (base_type, max_len, prec, scale) {
            (t @ ("varchar" | "nvarchar" | "char" | "nchar" | "varbinary"), Some(-1), _, _) => {
                format!("{}(MAX)", t)
            }
            (t @ ("varchar" | "nvarchar" | "char" | "nchar" | "varbinary"), Some(n), _, _) => {
                format!("{}({})", t, n)
            }
            (t @ ("decimal" | "numeric"), _, Some(p), Some(s)) => format!("{}({},{})", t, p, s),
            (t, _, _, _) => t.to_string(),
        };

        let is_primary_key = pk_cols.contains_key(&name);
        cols.push(ColumnItem {
            name,
            data_type,
            nullable,
            is_primary_key,
        });
    }

    Ok(cols)
}

/// Fetch all view definitions in a SQL Server / Fabric database in a single fast round trip
/// (eliminating N+1 `script_object` calls during cross-schema view lineage & blast-radius tracing).
pub async fn list_all_view_definitions(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<std::collections::HashMap<String, String>, String> {
    let mut client = connect_tds(profile, Some(database)).await?;
    let mut map: std::collections::HashMap<String, String> = std::collections::HashMap::new();

    let queries = [
        "SELECT s.name AS schema_name, o.name AS view_name, m.definition \
         FROM sys.sql_modules m \
         INNER JOIN sys.objects o ON m.object_id = o.object_id \
         INNER JOIN sys.schemas s ON o.schema_id = s.schema_id \
         WHERE o.type = 'V' AND m.definition IS NOT NULL",
        "SELECT TABLE_SCHEMA, TABLE_NAME, VIEW_DEFINITION \
         FROM INFORMATION_SCHEMA.VIEWS \
         WHERE VIEW_DEFINITION IS NOT NULL",
    ];

    for q in &queries {
        if let Ok(stream) = client.simple_query(*q).await {
            if let Ok(rows) = stream.into_first_result().await {
                for r in rows {
                    let sch = r.try_get::<&str, _>(0).ok().flatten().unwrap_or("").trim();
                    let name = r.try_get::<&str, _>(1).ok().flatten().unwrap_or("").trim();
                    let def = r.try_get::<&str, _>(2).ok().flatten().unwrap_or("");
                    if !name.is_empty() && !def.trim().is_empty() {
                        let key = if sch.is_empty() {
                            name.to_ascii_lowercase()
                        } else {
                            format!("{}.{}", sch, name).to_ascii_lowercase()
                        };
                        map.entry(key).or_insert_with(|| def.to_string());
                    }
                }
                if !map.is_empty() {
                    return Ok(map);
                }
            }
        }
    }

    Ok(map)
}

/// Bulk-fetch all table & view columns for a Fabric / SQL Server database in ONE TDS round-trip
/// (instead of N+1 sequential `list_columns` calls during ER Diagram & E2E Lineage expansion!).
pub async fn list_all_columns(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<std::collections::HashMap<String, Vec<ColumnItem>>, String> {
    let mut client = connect_tds(profile, Some(database)).await?;
    let mut map: std::collections::HashMap<String, Vec<ColumnItem>> = std::collections::HashMap::new();
    let sql = "SELECT c.TABLE_SCHEMA, c.TABLE_NAME, c.COLUMN_NAME, c.DATA_TYPE, c.IS_NULLABLE \
               FROM INFORMATION_SCHEMA.COLUMNS c \
               ORDER BY c.TABLE_SCHEMA, c.TABLE_NAME, c.ORDINAL_POSITION";
    let stream = client
        .simple_query(sql)
        .await
        .map_err(|e| format!("Bulk column query failed: {}", e))?;
    let rows = stream
        .into_first_result()
        .await
        .map_err(|e| format!("Bulk column read failed: {}", e))?;
    for r in rows {
        let sch = r.try_get::<&str, _>(0).ok().flatten().unwrap_or("").trim();
        let tbl = r.try_get::<&str, _>(1).ok().flatten().unwrap_or("").trim();
        let col = r.try_get::<&str, _>(2).ok().flatten().unwrap_or("").trim();
        let dt = r.try_get::<&str, _>(3).ok().flatten().unwrap_or("").trim();
        let null_str = r.try_get::<&str, _>(4).ok().flatten().unwrap_or("YES");
        if tbl.is_empty() || col.is_empty() {
            continue;
        }
        let key = if sch.is_empty() {
            tbl.to_ascii_lowercase()
        } else {
            format!("{}.{}", sch, tbl).to_ascii_lowercase()
        };
        map.entry(key).or_default().push(ColumnItem {
            name: col.to_string(),
            data_type: dt.to_string(),
            nullable: null_str.eq_ignore_ascii_case("YES"),
            is_primary_key: false,
        });
    }
    Ok(map)
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let mut client = connect_tds(profile, Some(database)).await?;
    let q_ident = |s: &str| format!("[{}]", s.replace(']', "]]"));
    let full = format!("{}.{}", q_ident(schema), q_ident(name));

    if kind != "TABLE" {
        let queries = [
            format!(
                "SELECT m.definition FROM sys.sql_modules m \
                 INNER JOIN sys.objects o ON m.object_id = o.object_id \
                 INNER JOIN sys.schemas s ON o.schema_id = s.schema_id \
                 WHERE s.name = N'{}' AND o.name = N'{}'",
                escape_sql_str(schema),
                escape_sql_str(name)
            ),
            format!(
                "SELECT OBJECT_DEFINITION(OBJECT_ID(N'{}'))",
                escape_sql_str(&full)
            ),
            format!(
                "SELECT VIEW_DEFINITION FROM INFORMATION_SCHEMA.VIEWS \
                 WHERE TABLE_SCHEMA = N'{}' AND TABLE_NAME = N'{}'",
                escape_sql_str(schema),
                escape_sql_str(name)
            ),
        ];

        for q in &queries {
            if let Ok(stream) = client.simple_query(q).await {
                if let Ok(rows) = stream.into_first_result().await {
                    if let Some(def) = rows
                        .first()
                        .and_then(|r| r.try_get::<&str, _>(0).ok().flatten())
                    {
                        if !def.trim().is_empty() {
                            return Ok(def.to_string());
                        }
                    }
                }
            }
        }
    }

    // Synthesize clean CREATE TABLE DDL from INFORMATION_SCHEMA.COLUMNS
    let cols = list_columns(profile, database, schema, name).await?;
    let mut lines = Vec::with_capacity(cols.len());
    let mut pks = Vec::new();
    for c in &cols {
        let null_str = if c.nullable { "NULL" } else { "NOT NULL" };
        lines.push(format!("    {} {} {}", q_ident(&c.name), c.data_type, null_str));
        if c.is_primary_key {
            pks.push(q_ident(&c.name));
        }
    }
    if !pks.is_empty() {
        lines.push(format!("    PRIMARY KEY ({})", pks.join(", ")));
    }
    Ok(format!("CREATE TABLE {} (\n{}\n);\n", full, lines.join(",\n")))
}

/// Execute a T-SQL script (with `GO` batch splitting, multi-resultset capture, and optional Estimated/Actual `SHOWPLAN_XML`).
pub async fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let t0 = Instant::now();
    if estimated_plan && actual_plan {
        return Err("Cannot request both estimated and actual execution plan simultaneously.".into());
    }
    let batches = split_tsql_go_batches(sql);
    let non_empty_batches: Vec<&str> = batches
        .iter()
        .map(|s| s.as_str())
        .filter(|s| !s.trim().is_empty())
        .collect();
    if estimated_plan {
        if non_empty_batches.len() > 1 {
            return Err("Estimated execution plan requires a single batch (GO batch separators are not allowed).".into());
        }
        for b in &non_empty_batches {
            let up = b.to_ascii_uppercase();
            if up.contains("SHOWPLAN_XML") || up.contains("SHOWPLAN_ALL") || up.contains("SHOWPLAN_TEXT") {
                return Err("Estimated execution plan refused: batch must not toggle SHOWPLAN directives.".into());
            }
        }
    }

    let mut client = connect_tds(profile, database).await?;
    let mut result_sets: Vec<ResultSetGrid> = Vec::new();
    let mut messages: Vec<QueryMessage> = Vec::new();
    let mut plan_xml: Option<String> = None;
    let mut actual_plan_fallback_reason: Option<String> = None;
    let mut statistics_xml_on = false;
    let mut showplan_xml_on = false;
    let want_plan = estimated_plan || actual_plan;

    if actual_plan {
        let stat_res = match client.simple_query("SET STATISTICS XML ON").await {
            Ok(s) => s.into_results().await.map(|_| ()),
            Err(e) => Err(e),
        };
        match stat_res {
            Ok(()) => statistics_xml_on = true,
            Err(e) => {
                // Microsoft Fabric SQL Analytics Endpoint / Warehouse does not support
                // SET STATISTICS XML ON; defer fallback to after executing the query.
                let (reason, _) = extract_tds_error(&e);
                actual_plan_fallback_reason = Some(reason);
            }
        }
    } else if estimated_plan {
        client
            .simple_query("SET SHOWPLAN_XML ON")
            .await
            .map_err(|e| format!("SET SHOWPLAN_XML ON failed: {}", e))?
            .into_results()
            .await
            .map_err(|e| format!("SET SHOWPLAN_XML ON failed: {}", e))?;
        showplan_xml_on = true;
    }

    let max_keep = if max_rows == 0 { 100_000 } else { max_rows };

    for (batch_idx, batch_sql) in batches.iter().enumerate() {
        if batch_sql.trim().is_empty() {
            continue;
        }
        let mut stream = match client.simple_query(batch_sql).await {
            Ok(s) => s,
            Err(e) => {
                let (msg, line) = extract_tds_error(&e);
                messages.push(QueryMessage {
                    level: "error".to_string(),
                    text: msg,
                    line,
                });
                break;
            }
        };

        let mut current_cols: Option<Vec<ColumnDef>> = None;
        let mut current_rows: Vec<Vec<Option<String>>> = Vec::new();
        let mut current_is_plan_rs = false;
        let mut total_read: usize = 0;
        let mut truncated = false;

        use futures_util::StreamExt;
        while let Some(item_res) = stream.next().await {
            match item_res {
                Ok(QueryItem::Metadata(meta)) => {
                    if let Some(cols) = current_cols.take() {
                        if !current_is_plan_rs {
                            result_sets.push(ResultSetGrid {
                                columns: cols,
                                rows: std::mem::take(&mut current_rows),
                                truncated,
                                total_rows_read: total_read,
                            });
                        } else {
                            current_rows.clear();
                        }
                        total_read = 0;
                        truncated = false;
                        current_is_plan_rs = false;
                    }
                    let cols = meta
                        .columns()
                        .iter()
                        .map(|c| ColumnDef {
                            name: c.name().to_string(),
                            data_type: format!("{:?}", c.column_type()),
                        })
                        .collect();
                    current_cols = Some(cols);
                }
                Ok(QueryItem::Row(row)) => {
                    let vals = format_row(&row);
                    if want_plan && (showplan_xml_on || statistics_xml_on) {
                        let is_single_plan_col = current_cols.as_ref().is_some_and(|cols| {
                            cols.len() == 1
                                && (cols[0].name.to_ascii_lowercase().contains("showplan")
                                    || cols[0].data_type.eq_ignore_ascii_case("Xml"))
                        });
                        if is_single_plan_col {
                            if let Some(Some(xml)) = vals.first() {
                                if xml.contains("<ShowPlanXML") {
                                    plan_xml = Some(xml.clone());
                                    current_is_plan_rs = true;
                                    continue;
                                }
                            }
                        }
                    }
                    total_read += 1;
                    if current_rows.len() < max_keep {
                        current_rows.push(vals);
                    } else {
                        truncated = true;
                    }
                }
                Err(e) => {
                    let (msg, line) = extract_tds_error(&e);
                    messages.push(QueryMessage {
                        level: "error".to_string(),
                        text: msg,
                        line,
                    });
                    break;
                }
            }
        }

        if let Some(cols) = current_cols.take() {
            if !current_is_plan_rs {
                messages.push(QueryMessage {
                    level: "info".to_string(),
                    text: format!(
                        "Batch {}: ({} row{} returned{})",
                        batch_idx + 1,
                        total_read,
                        if total_read == 1 { "" } else { "s" },
                        if truncated {
                            format!(", displaying first {}", max_keep)
                        } else {
                            String::new()
                        }
                    ),
                    line: None,
                });
                result_sets.push(ResultSetGrid {
                    columns: cols,
                    rows: current_rows,
                    truncated,
                    total_rows_read: total_read,
                });
            }
        } else if !messages.iter().any(|m| m.level == "error") {
            messages.push(QueryMessage {
                level: "info".to_string(),
                text: format!("Batch {}: Command completed successfully.", batch_idx + 1),
                line: None,
            });
        }
    }

    let elapsed = t0.elapsed().as_millis() as u64;

    if showplan_xml_on {
        if let Ok(off) = client.simple_query("SET SHOWPLAN_XML OFF").await {
            let _ = off.into_results().await;
        }
    }
    if statistics_xml_on {
        if let Ok(off) = client.simple_query("SET STATISTICS XML OFF").await {
            let _ = off.into_results().await;
        }
    }

    if let Some(reason) = actual_plan_fallback_reason.as_deref() {
        if plan_xml.is_none() && !messages.iter().any(|m| m.level == "error") {
            let showplan_ok = match client.simple_query("SET SHOWPLAN_XML ON").await {
                Ok(s) => s.into_results().await.is_ok(),
                Err(_) => false,
            };
            if showplan_ok {
                for batch_sql in &non_empty_batches {
                    let up = batch_sql.to_ascii_uppercase();
                    if up.contains("SHOWPLAN_XML") || up.contains("SHOWPLAN_ALL") || up.contains("SHOWPLAN_TEXT") {
                        continue;
                    }
                    if let Ok(mut pstream) = client.simple_query(*batch_sql).await {
                        use futures_util::StreamExt;
                        while let Some(item_res) = pstream.next().await {
                            if let Ok(QueryItem::Row(row)) = item_res {
                                let vals = format_row(&row);
                                if let Some(Some(xml)) = vals.first() {
                                    if xml.contains("<ShowPlanXML") {
                                        plan_xml = Some(xml.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                if let Ok(off) = client.simple_query("SET SHOWPLAN_XML OFF").await {
                    let _ = off.into_results().await;
                }
            }
        }
        messages.push(QueryMessage {
            level: "info".to_string(),
            text: if plan_xml.is_some() {
                format!(
                    "Actual Plan fallback: SET STATISTICS XML ON is not supported by this endpoint ({}). Executed query with real timings and attached the Estimated Execution Plan.",
                    reason
                )
            } else {
                format!(
                    "Actual Plan unavailable: SET STATISTICS XML ON is not supported by this endpoint ({}), and Estimated SHOWPLAN_XML could not be retrieved for this batch.",
                    reason
                )
            },
            line: None,
        });
    }

    messages.push(QueryMessage {
        level: "info".to_string(),
        text: format!("Completion time: {:.2}s", elapsed as f64 / 1000.0),
        line: None,
    });

    let plan_tree = plan_xml.as_deref().and_then(parse_showplan_xml);
    let missing_indexes = plan_xml
        .as_deref()
        .map(parse_missing_indexes)
        .unwrap_or_default();
    let plan_mode = if plan_xml.is_some() {
        Some(if statistics_xml_on { "actual" } else { "estimated" }.to_string())
    } else {
        None
    };

    Ok(QueryResultPayload {
        result_sets,
        messages,
        execution_ms: elapsed,
        engine_ms: None,
        data_scanned_bytes: None,
        plan_xml,
        plan_tree,
        plan_mode,
        missing_indexes,
        server_timings: None,
        dax_plan: None,
    })
}

/// Live Activity Monitor for SQL Server & Microsoft Fabric (`sys.dm_exec_sessions` + `sys.dm_exec_requests`).
pub async fn list_activity(
    profile: &ConnectionProfile,
    database: Option<&str>,
) -> Result<Vec<ActiveSessionItem>, String> {
    let mut client = connect_tds(profile, database).await?;
    let primary_sql = "\
SELECT TOP 100
    CAST(s.session_id AS VARCHAR(20)) AS session_id,
    ISNULL(r.status, s.status) AS status,
    ISNULL(s.login_name, '') AS login_name,
    ISNULL(DB_NAME(ISNULL(r.database_id, s.database_id)), '') AS database_name,
    ISNULL(r.command, '') AS command,
    ISNULL(r.wait_type, '') AS wait_type,
    CAST(ISNULL(r.blocking_session_id, 0) AS VARCHAR(20)) AS blocking_session_id,
    CAST(ISNULL(r.cpu_time, s.cpu_time) AS BIGINT) AS cpu_ms,
    CAST(ISNULL(r.total_elapsed_time, 0) AS BIGINT) AS elapsed_ms,
    ISNULL(SUBSTRING(t.text, 1, 500), '') AS sql_text
FROM sys.dm_exec_sessions s
LEFT JOIN sys.dm_exec_requests r ON s.session_id = r.session_id
OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t
WHERE s.is_user_process = 1
ORDER BY CASE WHEN r.session_id IS NOT NULL THEN 0 ELSE 1 END, elapsed_ms DESC";

    let fallback_sql = "\
SELECT TOP 100
    CAST(s.session_id AS VARCHAR(20)) AS session_id,
    ISNULL(r.status, s.status) AS status,
    ISNULL(s.login_name, '') AS login_name,
    '' AS database_name,
    ISNULL(r.command, '') AS command,
    ISNULL(r.wait_type, '') AS wait_type,
    CAST(ISNULL(r.blocking_session_id, 0) AS VARCHAR(20)) AS blocking_session_id,
    CAST(ISNULL(r.cpu_time, 0) AS BIGINT) AS cpu_ms,
    CAST(ISNULL(r.total_elapsed_time, 0) AS BIGINT) AS elapsed_ms,
    '' AS sql_text
FROM sys.dm_exec_sessions s
LEFT JOIN sys.dm_exec_requests r ON s.session_id = r.session_id
WHERE s.is_user_process = 1
ORDER BY elapsed_ms DESC";

    let primary_rows = match client.simple_query(primary_sql).await {
        Ok(stream) => stream.into_first_result().await.ok(),
        Err(_) => None,
    };

    let rows = match primary_rows {
        Some(r) => r,
        None => client
            .simple_query(fallback_sql)
            .await
            .map_err(|e| format!("Activity Monitor query failed: {}", e))?
            .into_first_result()
            .await
            .map_err(|e| format!("Activity Monitor read failed: {}", e))?,
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let cells = format_row(&row);
        let s = |i: usize| cells.get(i).and_then(|c| c.clone()).unwrap_or_default();
        let n = |i: usize| s(i).parse::<i64>().unwrap_or(0);
        let blk = s(6);
        out.push(ActiveSessionItem {
            session_id: s(0),
            status: s(1),
            login_name: s(2),
            database_name: s(3),
            command: s(4),
            wait_type: s(5),
            blocking_session_id: if blk == "0" { String::new() } else { blk },
            cpu_ms: n(7),
            elapsed_ms: n(8),
            sql_text: s(9).trim().to_string(),
        });
    }
    Ok(out)
}

pub async fn kill_session(profile: &ConnectionProfile, session_id: &str) -> Result<String, String> {
    let spid: u32 = session_id
        .trim()
        .parse()
        .map_err(|_| format!("Invalid numeric SPID '{}'", session_id))?;
    if spid < 50 {
        return Err("Refusing to KILL system session (SPID < 50).".into());
    }
    let mut client = connect_tds(profile, None).await?;
    client
        .simple_query(&format!("KILL {}", spid))
        .await
        .map_err(|e| format!("KILL {} failed: {}", spid, e))?
        .into_results()
        .await
        .map_err(|e| format!("KILL {} failed: {}", spid, e))?;
    Ok(format!("Terminated session SPID {}", spid))
}

fn validate_sql_type(raw: &str) -> Result<String, String> {
    let ty = raw.trim().to_ascii_uppercase();
    let ok = matches!(
        ty.as_str(),
        "BIGINT" | "INT" | "INTEGER" | "SMALLINT" | "TINYINT" | "FLOAT" | "REAL" | "BIT"
            | "DATE" | "DATETIME" | "DATETIME2" | "UNIQUEIDENTIFIER"
            | "NVARCHAR(MAX)" | "VARCHAR(MAX)"
    ) || {
        // Allow NVARCHAR(1..=4000), VARCHAR(1..=8000), DECIMAL(P,S), NUMERIC(P,S) with strictly numeric args
        if let Some(rest) = ty.strip_prefix("NVARCHAR(") {
            rest.strip_suffix(')')
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| (1..=4000).contains(&n))
                .unwrap_or(false)
        } else if let Some(rest) = ty.strip_prefix("VARCHAR(") {
            rest.strip_suffix(')')
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| (1..=8000).contains(&n))
                .unwrap_or(false)
        } else if let Some(rest) = ty.strip_prefix("DECIMAL(").or_else(|| ty.strip_prefix("NUMERIC(")) {
            rest.strip_suffix(')')
                .map(|inner| {
                    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
                    parts.len() == 2
                        && parts[0].parse::<u8>().map(|p| (1..=38).contains(&p)).unwrap_or(false)
                        && parts[1].parse::<u8>().map(|s| s <= 38).unwrap_or(false)
                })
                .unwrap_or(false)
        } else {
            false
        }
    };
    if ok {
        Ok(ty)
    } else {
        Err(format!("Unsupported or invalid SQL column type: '{}'", raw))
    }
}

/// Bulk-import rows into a SQL Server table (creates table if requested, uses native TDS `bulk_insert`).
pub async fn bulk_import_table(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
    columns: &[ImportColumnSpec],
    rows: &[Vec<Option<String>>],
    create_table: bool,
) -> Result<usize, String> {
    if columns.is_empty() {
        return Err("Cannot bulk import a table with 0 columns.".to_string());
    }
    let mut client = connect_tds(profile, Some(database)).await?;
    let full_name = format!("[{}].[{}]", schema.replace(']', "]]"), table.replace(']', "]]"));

    if create_table {
        let mut col_defs: Vec<String> = Vec::with_capacity(columns.len());
        for c in columns {
            let safe_ty = validate_sql_type(&c.inferred_sql_type)?;
            col_defs.push(format!(
                "    [{}] {} {}",
                c.name.replace(']', "]]"),
                safe_ty,
                if c.nullable { "NULL" } else { "NOT NULL" }
            ));
        }
        let ddl = format!("CREATE TABLE {} (\n{}\n)", full_name, col_defs.join(",\n"));
        client
            .simple_query(&ddl)
            .await
            .map_err(|e| format!("CREATE TABLE failed: {}", e))?
            .into_results()
            .await
            .map_err(|e| format!("CREATE TABLE execution failed: {}", e))?;
    }

    let mut req = client
        .bulk_insert(&full_name)
        .await
        .map_err(|e| format!("TDS bulk_insert init failed: {}", e))?;

    for row in rows {
        let mut token_row = TokenRow::new();
        for (i, col) in columns.iter().enumerate() {
            let val = row.get(i).and_then(|o| o.as_deref());
            let sql_ty = col.inferred_sql_type.trim().to_ascii_uppercase();
            if sql_ty.starts_with("BIGINT") {
                let parsed = val.and_then(|v| v.trim().parse::<i64>().ok());
                token_row.push(ColumnData::I64(parsed));
            } else if sql_ty == "INT" || sql_ty == "INTEGER" {
                let parsed = val.and_then(|v| v.trim().parse::<i32>().ok());
                token_row.push(ColumnData::I32(parsed));
            } else if sql_ty.starts_with("FLOAT") || sql_ty.starts_with("REAL") {
                let parsed = val
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .filter(|f| f.is_finite());
                token_row.push(ColumnData::F64(parsed));
            } else if sql_ty == "BIT" {
                let parsed = val.and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
                    "1" | "true" | "yes" => Some(true),
                    "0" | "false" | "no" => Some(false),
                    _ => None,
                });
                token_row.push(ColumnData::Bit(parsed));
            } else {
                match val {
                    Some(v) => token_row.push(ColumnData::String(Some(v.to_string().into()))),
                    None => token_row.push(ColumnData::String(None)),
                }
            }
        }
        req.send(token_row)
            .await
            .map_err(|e| format!("TDS bulk_insert row failed: {}", e))?;
    }

    let res = req
        .finalize()
        .await
        .map_err(|e| format!("TDS bulk_insert finalize failed: {}", e))?;

    Ok(res.total() as usize)
}

fn format_row(row: &tiberius::Row) -> Vec<Option<String>> {
    row.cells()
        .map(|(_, data)| format_col_data(Some(data)))
        .collect()
}

fn format_col_data(data: Option<&ColumnData<'_>>) -> Option<String> {
    let d = data?;
    match d {
        ColumnData::U8(v) => v.map(|x| x.to_string()),
        ColumnData::I16(v) => v.map(|x| x.to_string()),
        ColumnData::I32(v) => v.map(|x| x.to_string()),
        ColumnData::I64(v) => v.map(|x| x.to_string()),
        ColumnData::F32(v) => v.map(|x| x.to_string()),
        ColumnData::F64(v) => v.map(|x| x.to_string()),
        ColumnData::Bit(v) => v.map(|x| if x { "true" } else { "false" }.to_string()),
        ColumnData::String(v) => v.as_ref().map(|s| s.to_string()),
        ColumnData::Guid(v) => v.map(|u| u.to_string()),
        ColumnData::Binary(v) => v.as_ref().map(|b| {
            let mut s = String::with_capacity(2 + b.len() * 2);
            s.push_str("0x");
            for byte in b.iter().take(64) {
                s.push_str(&format!("{:02X}", byte));
            }
            if b.len() > 64 {
                s.push_str("...");
            }
            s
        }),
        ColumnData::Numeric(v) => v.map(|n| n.to_string()),
        ColumnData::Xml(v) => v.as_ref().map(|x| x.to_string()),
        ColumnData::DateTime(v) => v.map(|dt| {
            let base = chrono::NaiveDate::from_ymd_opt(1900, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let ms = (dt.seconds_fragments() as i64).saturating_mul(1000) / 300;
            base.checked_add_signed(chrono::Duration::days(dt.days() as i64))
                .and_then(|d| d.checked_add_signed(chrono::Duration::milliseconds(ms)))
                .map(|ts| ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
                .unwrap_or_else(|| "(invalid datetime)".to_string())
        }),
        ColumnData::SmallDateTime(v) => v.map(|dt| {
            let base = chrono::NaiveDate::from_ymd_opt(1900, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap();
            base.checked_add_signed(chrono::Duration::days(dt.days() as i64))
                .and_then(|d| d.checked_add_signed(chrono::Duration::minutes(dt.seconds_fragments() as i64)))
                .map(|ts| ts.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| "(invalid smalldatetime)".to_string())
        }),
        ColumnData::Date(v) => v.map(|d| {
            let base = chrono::NaiveDate::from_ymd_opt(1, 1, 1).unwrap();
            base.checked_add_signed(chrono::Duration::days(d.days() as i64))
                .map(|dt| dt.format("%Y-%m-%d").to_string())
                .unwrap_or_else(|| "(invalid date)".to_string())
        }),
        ColumnData::Time(v) => v.map(|t| {
            let exp = 9u32.saturating_sub(t.scale() as u32);
            let nanos = t.increments().saturating_mul(10u64.pow(exp));
            let secs = nanos / 1_000_000_000;
            let rem_ns = nanos % 1_000_000_000;
            let h = secs / 3600;
            let m = (secs % 3600) / 60;
            let s = secs % 60;
            if rem_ns > 0 {
                format!("{:02}:{:02}:{:02}.{:03}", h, m, s, rem_ns / 1_000_000)
            } else {
                format!("{:02}:{:02}:{:02}", h, m, s)
            }
        }),
        ColumnData::DateTime2(v) => v.map(|dt2| {
            let base = chrono::NaiveDate::from_ymd_opt(1, 1, 1).unwrap();
            let date_str = base
                .checked_add_signed(chrono::Duration::days(dt2.date().days() as i64))
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_else(|| "0001-01-01".to_string());
            let t = dt2.time();
            let exp = 9u32.saturating_sub(t.scale() as u32);
            let nanos = t.increments().saturating_mul(10u64.pow(exp));
            let secs = nanos / 1_000_000_000;
            let rem_ns = nanos % 1_000_000_000;
            let h = secs / 3600;
            let m = (secs % 3600) / 60;
            let s = secs % 60;
            if rem_ns > 0 {
                format!("{} {:02}:{:02}:{:02}.{:03}", date_str, h, m, s, rem_ns / 1_000_000)
            } else {
                format!("{} {:02}:{:02}:{:02}", date_str, h, m, s)
            }
        }),
        ColumnData::DateTimeOffset(v) => v.map(|dto| {
            let dt2 = dto.datetime2();
            let base = chrono::NaiveDate::from_ymd_opt(1, 1, 1).unwrap();
            let date_str = base
                .checked_add_signed(chrono::Duration::days(dt2.date().days() as i64))
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_else(|| "0001-01-01".to_string());
            let t = dt2.time();
            let exp = 9u32.saturating_sub(t.scale() as u32);
            let nanos = t.increments().saturating_mul(10u64.pow(exp));
            let secs = nanos / 1_000_000_000;
            let h = secs / 3600;
            let m = (secs % 3600) / 60;
            let s = secs % 60;
            let off_m = dto.offset();
            let sign = if off_m >= 0 { '+' } else { '-' };
            let abs_m = off_m.unsigned_abs();
            format!(
                "{} {:02}:{:02}:{:02} {}{:02}:{:02}",
                date_str,
                h,
                m,
                s,
                sign,
                abs_m / 60,
                abs_m % 60
            )
        }),
    }
}

fn extract_tds_error(err: &tiberius::error::Error) -> (String, Option<u32>) {
    if let tiberius::error::Error::Server(tok) = err {
        return (
            format!(
                "Msg {}, Level {}, State {}, Line {}: {}",
                tok.code(),
                tok.class(),
                tok.state(),
                tok.line(),
                tok.message()
            ),
            Some(tok.line()),
        );
    }
    (err.to_string(), None)
}

fn escape_sql_str(s: &str) -> String {
    s.replace('\'', "''")
}

/// Parse a standalone T-SQL `GO [count] [-- comment]` separator line, returning `Some(repeat_count)`.
fn parse_go_separator(trimmed: &str) -> Option<usize> {
    let without_comment = trimmed.split("--").next().unwrap_or("").trim();
    let mut parts = without_comment.split_whitespace();
    let kw = parts.next()?;
    if !kw.eq_ignore_ascii_case("GO") {
        return None;
    }
    match parts.next() {
        None => Some(1),
        Some(n_str) => {
            if parts.next().is_some() {
                return None;
            }
            n_str.parse::<usize>().ok().filter(|&n| n >= 1 && n <= 1000)
        }
    }
}

/// Split a T-SQL script into batches separated by standalone `GO [count]` lines.
pub fn split_tsql_go_batches(sql: &str) -> Vec<String> {
    let mut batches = Vec::new();
    let mut current = String::new();
    let mut in_block_comment = false;

    for line in sql.lines() {
        let trimmed = line.trim();
        if !in_block_comment {
            if let Some(repeat) = parse_go_separator(trimmed) {
                if !current.trim().is_empty() {
                    let batch = std::mem::take(&mut current);
                    for _ in 0..repeat {
                        batches.push(batch.clone());
                    }
                }
                continue;
            }
        }
        // Track /* ... */ block comments
        let mut rest = line;
        loop {
            if in_block_comment {
                if let Some(end) = rest.find("*/") {
                    in_block_comment = false;
                    rest = &rest[end + 2..];
                } else {
                    break;
                }
            } else if let Some(start) = rest.find("/*") {
                in_block_comment = true;
                rest = &rest[start + 2..];
            } else {
                break;
            }
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        batches.push(current);
    }
    batches
}

const MAX_PLAN_DEPTH: usize = 64;

/// Lightweight parser for SQL Server & Microsoft Fabric `SHOWPLAN_XML` `<RelOp>` operator trees.
pub fn parse_showplan_xml(xml: &str) -> Option<PlanOperator> {
    let mut idx = 0;
    let mut root = parse_next_relop(xml, &mut idx, 0)?;
    let stmt_cost = extract_xml_attr(xml, "StatementSubTreeCost")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|&c| c > 0.0);
    let total_cost = stmt_cost
        .or_else(|| (root.subtree_cost > 0.0).then_some(root.subtree_cost))
        .unwrap_or_else(|| sum_operator_self_cost(&root))
        .max(1e-9);
    assign_cost_pct(&mut root, total_cost);
    Some(root)
}

fn sum_operator_self_cost(op: &PlanOperator) -> f64 {
    let kids: f64 = op.children.iter().map(sum_operator_self_cost).sum();
    op.estimated_cost_pct + kids
}

fn assign_cost_pct(op: &mut PlanOperator, total_cost: f64) {
    let children_sub: f64 = op.children.iter().map(|c| c.subtree_cost).sum();
    let self_cost = if op.subtree_cost > 0.0 {
        (op.subtree_cost - children_sub).max(op.estimated_cost_pct)
    } else {
        op.estimated_cost_pct
    };
    op.estimated_cost_pct = ((self_cost / total_cost) * 100.0).clamp(0.0, 100.0);
    for ch in &mut op.children {
        assign_cost_pct(ch, total_cost);
    }
}

fn parse_next_relop(xml: &str, pos: &mut usize, depth: usize) -> Option<PlanOperator> {
    if depth >= MAX_PLAN_DEPTH {
        return None;
    }
    let rel_start = xml[*pos..].find("<RelOp ")? + *pos;
    let tag_end = xml[rel_start..].find('>')? + rel_start;
    let header = &xml[rel_start..=tag_end];

    let id = extract_xml_attr(header, "NodeId").unwrap_or_else(|| "0".into());
    let physical_op = extract_xml_attr(header, "PhysicalOp").unwrap_or_else(|| "Operator".into());
    let logical_op = extract_xml_attr(header, "LogicalOp").unwrap_or_else(|| physical_op.clone());
    let subtree_cost = extract_xml_attr(header, "EstimatedTotalSubtreeCost")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let est_cpu = extract_xml_attr(header, "EstimateCPU")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let est_io = extract_xml_attr(header, "EstimateIO")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let estimated_rows = extract_xml_attr(header, "EstimateRows")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    // Find matching </RelOp> tracking nesting depth
    let mut cursor = tag_end + 1;
    let mut tag_depth = 1usize;
    let mut end_pos = xml.len();
    while cursor < xml.len() && tag_depth > 0 {
        let next_open = xml[cursor..].find("<RelOp ").map(|o| cursor + o);
        let next_close = xml[cursor..].find("</RelOp>").map(|c| cursor + c);
        match (next_open, next_close) {
            (Some(o), Some(c)) if o < c => {
                tag_depth += 1;
                cursor = o + 7;
            }
            (_, Some(c)) => {
                tag_depth -= 1;
                if tag_depth == 0 {
                    end_pos = c;
                }
                cursor = c + 8;
            }
            _ => break,
        }
    }

    let inner = &xml[tag_end + 1..end_pos];
    // Only inspect this operator's own `<Object ...>` tag (before any nested child `<RelOp>`),
    // ignoring `<OutputList><ColumnReference ... Table="..."/>` which lists projected columns.
    let own_xml = match inner.find("<RelOp ") {
        Some(first_child) => &inner[..first_child],
        None => inner,
    };
    let object_name = own_xml.find("<Object ").and_then(|obj_start| {
        let obj_end = own_xml[obj_start..].find('>')? + obj_start;
        let obj_tag = &own_xml[obj_start..=obj_end];
        let t = extract_xml_attr(obj_tag, "Table")?;
        let sch = extract_xml_attr(obj_tag, "Schema").unwrap_or_default();
        Some(if sch.is_empty() {
            t
        } else {
            format!("{}.{}", sch, t)
        })
    });

    // Parse actual execution counters (<RunTimeCountersPerThread ActualRows="..." ActualElapsedms="..." ActualCPUms="..."/>)
    let mut has_runtime = false;
    let mut actual_rows_sum = 0.0f64;
    let mut actual_elapsed_max = 0.0f64;
    let mut actual_cpu_sum = 0.0f64;
    let mut rt_pos = 0usize;
    while let Some(rel) = own_xml[rt_pos..].find("<RunTimeCountersPerThread ") {
        let tag_start = rt_pos + rel;
        let Some(tag_len) = own_xml[tag_start..].find('>') else {
            break;
        };
        let rt_tag = &own_xml[tag_start..=tag_start + tag_len];
        has_runtime = true;
        if let Some(r) = extract_xml_attr(rt_tag, "ActualRows").and_then(|s| s.parse::<f64>().ok()) {
            actual_rows_sum += r;
        }
        if let Some(e) = extract_xml_attr(rt_tag, "ActualElapsedms").and_then(|s| s.parse::<f64>().ok()) {
            actual_elapsed_max = actual_elapsed_max.max(e);
        }
        if let Some(c) = extract_xml_attr(rt_tag, "ActualCPUms").and_then(|s| s.parse::<f64>().ok()) {
            actual_cpu_sum += c;
        }
        rt_pos = tag_start + tag_len + 1;
    }

    let mut children = Vec::new();
    let mut child_pos = tag_end + 1;
    while child_pos < end_pos {
        if let Some(child) = parse_next_relop(&xml[..end_pos], &mut child_pos, depth + 1) {
            children.push(child);
        } else {
            break;
        }
    }

    *pos = (end_pos + 8).min(xml.len());

    Some(PlanOperator {
        id,
        physical_op,
        logical_op,
        estimated_cost_pct: est_cpu + est_io, // temporarily holds raw self CPU+IO until normalized
        subtree_cost,
        estimated_rows,
        actual_rows: has_runtime.then_some(actual_rows_sum),
        actual_elapsed_ms: has_runtime.then_some(actual_elapsed_max),
        actual_cpu_ms: has_runtime.then_some(actual_cpu_sum),
        object_name,
        children,
    })
}

/// Extract `<MissingIndexGroup Impact="...">` recommendations from SQL Server `SHOWPLAN_XML`.
pub fn parse_missing_indexes(xml: &str) -> Vec<MissingIndexHint> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find("<MissingIndexGroup ") {
        let start = pos + rel;
        let Some(end_rel) = xml[start..].find("</MissingIndexGroup>") else {
            break;
        };
        let block = &xml[start..start + end_rel];
        let impact_pct = extract_xml_attr(block, "Impact")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);

        if let Some(mi_rel) = block.find("<MissingIndex ") {
            let mi_block = &block[mi_rel..];
            let database = extract_xml_attr(mi_block, "Database").unwrap_or_default();
            let schema = extract_xml_attr(mi_block, "Schema").unwrap_or_else(|| "[dbo]".into());
            let table = extract_xml_attr(mi_block, "Table").unwrap_or_default();

            let mut equality_cols = Vec::new();
            let mut inequality_cols = Vec::new();
            let mut include_cols = Vec::new();

            let mut cg_pos = 0usize;
            while let Some(cg_rel) = mi_block[cg_pos..].find("<ColumnGroup ") {
                let cg_start = cg_pos + cg_rel;
                let Some(cg_end_rel) = mi_block[cg_start..].find("</ColumnGroup>") else {
                    break;
                };
                let cg = &mi_block[cg_start..cg_start + cg_end_rel];
                let usage = extract_xml_attr(cg, "Usage").unwrap_or_default();
                let mut col_pos = 0usize;
                while let Some(c_rel) = cg[col_pos..].find("<Column ") {
                    let c_start = col_pos + c_rel;
                    let Some(c_end) = cg[c_start..].find('>') else {
                        break;
                    };
                    if let Some(name) = extract_xml_attr(&cg[c_start..=c_start + c_end], "Name") {
                        match usage.as_str() {
                            "EQUALITY" => equality_cols.push(name),
                            "INEQUALITY" => inequality_cols.push(name),
                            "INCLUDE" => include_cols.push(name),
                            _ => {}
                        }
                    }
                    col_pos = c_start + c_end + 1;
                }
                cg_pos = cg_start + cg_end_rel + 14;
            }

            let mut key_cols = equality_cols.clone();
            key_cols.extend(inequality_cols.clone());
            if !table.is_empty() && !key_cols.is_empty() {
                let q_br = |s: &str| {
                    let inner = s.trim().trim_matches(|c| c == '[' || c == ']');
                    format!("[{}]", inner.replace(']', "]]"))
                };
                let clean_tbl: String = table
                    .trim_matches(|c| c == '[' || c == ']')
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                let idx_name = format!(
                    "IX_{}_Missing_{}",
                    if clean_tbl.is_empty() { "Table" } else { &clean_tbl },
                    out.len() + 1
                );
                let safe_keys: Vec<String> = key_cols.iter().map(|c| q_br(c)).collect();
                let safe_inc: Vec<String> = include_cols.iter().map(|c| q_br(c)).collect();
                let mut ddl = format!(
                    "CREATE NONCLUSTERED INDEX [{}]\nON {}.{} ({})",
                    idx_name,
                    q_br(&schema),
                    q_br(&table),
                    safe_keys.join(", ")
                );
                if !safe_inc.is_empty() {
                    ddl.push_str(&format!("\nINCLUDE ({})", safe_inc.join(", ")));
                }
                ddl.push(';');

                out.push(MissingIndexHint {
                    impact_pct,
                    database,
                    schema,
                    table,
                    equality_cols,
                    inequality_cols,
                    include_cols,
                    create_sql: ddl,
                });
            }
        }
        pos = start + end_rel + 20;
    }
    out
}

fn extract_xml_attr(s: &str, attr: &str) -> Option<String> {
    let pat = format!("{}=\"", attr);
    let idx = s.find(&pat)?;
    let rest = &s[idx + pat.len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_sql_types_and_blocks_injection() {
        assert_eq!(validate_sql_type("bigint").unwrap(), "BIGINT");
        assert_eq!(validate_sql_type("NVARCHAR(255)").unwrap(), "NVARCHAR(255)");
        assert_eq!(validate_sql_type("VARCHAR(8000)").unwrap(), "VARCHAR(8000)");
        assert!(validate_sql_type("NVARCHAR(8000)").is_err());
        assert!(validate_sql_type("VARCHAR(8001)").is_err());
        assert_eq!(validate_sql_type("DECIMAL(18,2)").unwrap(), "DECIMAL(18,2)");
        assert!(validate_sql_type("NVARCHAR(10); DROP TABLE users--").is_err());
        assert!(validate_sql_type("NVARCHAR(99999)").is_err());
    }

    #[test]
    fn splits_go_batches_ignoring_comments() {
        let sql = "\
SELECT 1
GO
/* comment with
GO
inside block */
SELECT 2 -- inline
go 2
SELECT 3";
        let batches = split_tsql_go_batches(sql);
        // Batch 1 (SELECT 1) + Batch 2 repeated twice (go 2) + Batch 3 (SELECT 3) = 4 batches
        assert_eq!(batches.len(), 4);
        assert!(batches[0].contains("SELECT 1"));
        assert!(batches[1].contains("SELECT 2"));
        assert!(batches[2].contains("SELECT 2"));
        assert!(batches[3].contains("SELECT 3"));
    }

    #[test]
    fn parses_showplan_xml_costs_and_scoped_tables() {
        // Fabric often omits StatementSubTreeCost on the statement tag
        let xml = r#"
<ShowPlanXML>
  <RelOp NodeId="0" PhysicalOp="Top" LogicalOp="Top" EstimateRows="100" EstimateCPU="0.01" EstimateIO="0.00" EstimatedTotalSubtreeCost="0.50">
    <Top>
      <RelOp NodeId="1" PhysicalOp="Clustered Index Scan" LogicalOp="Clustered Index Scan" EstimateRows="1000" EstimateCPU="0.19" EstimateIO="0.30" EstimatedTotalSubtreeCost="0.49">
        <IndexScan>
          <Object Schema="[dbo]" Table="[orders]" />
        </IndexScan>
      </RelOp>
    </Top>
  </RelOp>
</ShowPlanXML>"#;

        let tree = parse_showplan_xml(xml).expect("plan should parse");
        assert_eq!(tree.physical_op, "Top");
        assert_eq!(tree.object_name, None, "parent Top must not inherit child table");
        assert!((tree.estimated_cost_pct - 2.0).abs() < 0.2);

        assert_eq!(tree.children.len(), 1);
        let scan = &tree.children[0];
        assert_eq!(scan.physical_op, "Clustered Index Scan");
        assert_eq!(scan.object_name.as_deref(), Some("[dbo].[orders]"));
        assert!((scan.estimated_cost_pct - 98.0).abs() < 0.2);
    }

    #[test]
    fn parses_actual_runtime_counters_and_missing_indexes() {
        let xml = r#"
<ShowPlanXML>
  <MissingIndexes>
    <MissingIndexGroup Impact="84.5">
      <MissingIndex Database="[Sales]" Schema="[dbo]" Table="[Orders]">
        <ColumnGroup Usage="EQUALITY"><Column Name="[CustomerId]" /></ColumnGroup>
        <ColumnGroup Usage="INEQUALITY"><Column Name="[OrderDate]" /></ColumnGroup>
        <ColumnGroup Usage="INCLUDE"><Column Name="[TotalAmount]" /></ColumnGroup>
      </MissingIndex>
    </MissingIndexGroup>
  </MissingIndexes>
  <RelOp NodeId="0" PhysicalOp="Table Scan" LogicalOp="Table Scan" EstimateRows="500" EstimateCPU="0.2" EstimateIO="0.8" EstimatedTotalSubtreeCost="1.0">
    <RunTimeInformation>
      <RunTimeCountersPerThread Thread="1" ActualRows="1200" ActualElapsedms="42" ActualCPUms="15" />
      <RunTimeCountersPerThread Thread="2" ActualRows="800" ActualElapsedms="38" ActualCPUms="12" />
    </RunTimeInformation>
    <TableScan><Object Schema="[dbo]" Table="[Orders]" /></TableScan>
  </RelOp>
</ShowPlanXML>"#;

        let tree = parse_showplan_xml(xml).expect("actual plan should parse");
        assert_eq!(tree.actual_rows, Some(2000.0));
        assert_eq!(tree.actual_elapsed_ms, Some(42.0));
        assert_eq!(tree.actual_cpu_ms, Some(27.0));

        let hints = parse_missing_indexes(xml);
        assert_eq!(hints.len(), 1);
        assert!((hints[0].impact_pct - 84.5).abs() < 0.01);
        assert!(hints[0].create_sql.contains("CREATE NONCLUSTERED INDEX"));
        assert!(hints[0].create_sql.contains("[CustomerId], [OrderDate]"));
        assert!(hints[0].create_sql.contains("INCLUDE ([TotalAmount])"));
    }
}
