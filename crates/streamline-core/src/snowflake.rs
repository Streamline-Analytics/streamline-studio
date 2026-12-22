//! Native Snowflake SQL engine powered by:
//!   - Snowflake SQL REST API v2 (`/api/v2/statements`) for Programmatic Access Tokens (PAT) & OAuth
//!   - Snowflake Session API (`/session/v1/login-request` + `/queries/v1/query-request`) for
//!     External Browser SSO (`externalbrowser`) and Username/Password login
//! Supports database/schema/object browsing, `GET_DDL`, partitioned result fetching, and
//! `EXPLAIN USING JSON` visual execution plans.

use crate::models::*;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static SESSION_CACHE: Lazy<Mutex<HashMap<String, String>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub fn clear_session_cache(profile_id: &str) {
    if let Ok(mut map) = SESSION_CACHE.lock() {
        map.remove(profile_id);
    }
}

pub fn normalize_base_url(profile: &ConnectionProfile) -> Result<String, String> {
    let raw = if !profile.host.trim().is_empty() {
        profile.host.trim()
    } else {
        profile.account.trim()
    };
    if raw.is_empty() {
        return Err(
            "Snowflake account or host is empty (e.g. xy12345.ap-southeast-2 or org-acct.snowflakecomputing.com)".into(),
        );
    }
    let trimmed = raw.trim_end_matches('/');
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.contains('.') && trimmed.contains("snowflakecomputing.com") {
        format!("https://{}", trimmed)
    } else {
        let acct = trimmed.replace('_', "-");
        format!("https://{}.snowflakecomputing.com", acct)
    };
    let parsed = url::Url::parse(&candidate)
        .map_err(|e| format!("Invalid Snowflake host URL: {}", e))?;
    let is_loopback = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost"));
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback) {
        return Err("Snowflake connections require HTTPS.".into());
    }
    Ok(candidate)
}

fn account_name_for_session(profile: &ConnectionProfile) -> String {
    let raw = if !profile.account.trim().is_empty() {
        profile.account.trim()
    } else {
        profile.host.trim()
    };
    raw.trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(".snowflakecomputing.com")
        .next()
        .unwrap_or(raw)
        .split('.')
        .next()
        .unwrap_or(raw)
        .to_uppercase()
}

fn quote_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn escape_sql_str(s: &str) -> String {
    s.replace('\'', "''")
}

/// Perform Snowflake External Browser SSO login by binding a localhost callback listener,
/// opening the IdP URL in the default browser, and exchanging the callback token for a session token.
async fn login_external_browser(
    client: &reqwest::Client,
    base_url: &str,
    profile: &ConnectionProfile,
) -> Result<String, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed binding SSO callback port: {}", e))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading callback port: {}", e))?
        .port();

    let acct = account_name_for_session(profile);
    let auth_req_url = format!("{}/session/authenticator-request", base_url);
    let auth_body = json!({
        "data": {
            "ACCOUNT_NAME": acct,
            "LOGIN_NAME": profile.username.trim(),
            "AUTHENTICATOR": "EXTERNALBROWSER",
            "BROWSER_MODE_REDIRECT_PORT": port.to_string(),
            "CLIENT_APP_ID": "StreamlineStudio",
            "CLIENT_APP_VERSION": "0.1.0"
        }
    });

    let resp = client
        .post(&auth_req_url)
        .json(&auth_body)
        .send()
        .await
        .map_err(|e| format!("Snowflake SSO init failed: {}", e))?;
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Snowflake SSO init JSON: {}", e))?;
    if !val.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
        let msg = val
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("SSO authenticator request failed");
        return Err(format!("Snowflake SSO error: {}", msg));
    }
    let sso_url = val
        .pointer("/data/ssoUrl")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Snowflake did not return ssoUrl".to_string())?
        .to_string();
    let proof_key = val
        .pointer("/data/proofKey")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Strictly validate ssoUrl is HTTPS before handing off to OS browser
    crate::platform::open_https_url(&sso_url, None)?;

    // Wait up to 120s for the browser redirect to hit 127.0.0.1:<port>/?token=...
    // Loop to ignore spurious browser requests such as `/favicon.ico`.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let (mut sock, req_line) = loop {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .ok_or_else(|| "Snowflake External Browser SSO timed out after 120s".to_string())?;
        let (mut s, _) = tokio::time::timeout(remaining, listener.accept())
            .await
            .map_err(|_| "Snowflake External Browser SSO timed out after 120s".to_string())?
            .map_err(|e| format!("SSO callback accept error: {}", e))?;

        let mut buf = vec![0u8; 8192];
        let n = s.read(&mut buf).await.unwrap_or(0);
        let first_line = String::from_utf8_lossy(&buf[..n])
            .lines()
            .next()
            .unwrap_or("")
            .to_string();
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");
        if target.starts_with("/favicon.ico") {
            let _ = s
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }
        break (s, first_line);
    };

    let html = "<html><body style=\"font-family:-apple-system,sans-serif;background:#090d16;color:#f1f5f9;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><div><h2>Streamline Studio</h2><p>Snowflake SSO authentication complete. You can close this tab.</p></div></body></html>";
    let http_resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = sock.write_all(http_resp.as_bytes()).await;

    let path = req_line.split_whitespace().nth(1).unwrap_or("");
    let query = path.split('?').nth(1).unwrap_or("");
    let raw_token = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("token="))
        .ok_or_else(|| "Snowflake SSO callback did not include ?token=".to_string())?;
    let sso_token = url::form_urlencoded::parse(format!("t={}", raw_token).as_bytes())
        .find(|(k, _)| k == "t")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| raw_token.to_string());

    let mut login_data = json!({
        "ACCOUNT_NAME": acct,
        "LOGIN_NAME": profile.username.trim(),
        "AUTHENTICATOR": "EXTERNALBROWSER",
        "TOKEN": sso_token,
        "PROOF_KEY": proof_key,
        "CLIENT_APP_ID": "StreamlineStudio",
        "CLIENT_APP_VERSION": "0.1.0"
    });
    attach_session_params(&mut login_data, profile);

    finish_session_login(client, base_url, &acct, login_data).await
}

async fn login_password_session(
    client: &reqwest::Client,
    base_url: &str,
    profile: &ConnectionProfile,
) -> Result<String, String> {
    if profile.username.trim().is_empty() || profile.password.is_empty() {
        return Err("Snowflake username and password are required for Password auth.".into());
    }
    let acct = account_name_for_session(profile);
    let mut login_data = json!({
        "ACCOUNT_NAME": acct,
        "LOGIN_NAME": profile.username.trim(),
        "PASSWORD": profile.password,
        "CLIENT_APP_ID": "StreamlineStudio",
        "CLIENT_APP_VERSION": "0.1.0"
    });
    attach_session_params(&mut login_data, profile);
    finish_session_login(client, base_url, &acct, login_data).await
}

fn attach_session_params(data: &mut Value, profile: &ConnectionProfile) {
    let mut params = serde_json::Map::new();
    if !profile.warehouse.trim().is_empty() {
        params.insert("WAREHOUSE".into(), json!(profile.warehouse.trim()));
    }
    if !profile.database.trim().is_empty() {
        params.insert("DATABASE".into(), json!(profile.database.trim()));
    }
    if !profile.schema_name.trim().is_empty() {
        params.insert("SCHEMA".into(), json!(profile.schema_name.trim()));
    }
    if !profile.role.trim().is_empty() {
        params.insert("ROLE".into(), json!(profile.role.trim()));
    }
    if !params.is_empty() {
        data["SESSION_PARAMETERS"] = Value::Object(params);
    }
}

async fn finish_session_login(
    client: &reqwest::Client,
    base_url: &str,
    acct: &str,
    login_data: Value,
) -> Result<String, String> {
    let mut parsed_url = url::Url::parse(&format!("{}/session/v1/login-request", base_url))
        .map_err(|e| format!("Invalid Snowflake login URL: {}", e))?;
    {
        let mut qp = parsed_url.query_pairs_mut();
        qp.append_pair("request_id", &uuid::Uuid::new_v4().to_string());
        if !acct.is_empty() {
            qp.append_pair("accountName", acct);
        }
    }
    let resp = client
        .post(parsed_url)
        .json(&json!({ "data": login_data }))
        .send()
        .await
        .map_err(|e| format!("Snowflake login failed: {}", e))?;
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Snowflake login JSON: {}", e))?;
    if !val.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
        let msg = val
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Authentication failed");
        return Err(format!("Snowflake login error: {}", msg));
    }
    val.pointer("/data/token")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "Snowflake login response missing session token".to_string())
}

async fn get_or_create_session_token(
    client: &reqwest::Client,
    base_url: &str,
    profile: &ConnectionProfile,
) -> Result<String, String> {
    if !profile.id.is_empty() {
        if let Ok(map) = SESSION_CACHE.lock() {
            if let Some(tok) = map.get(&profile.id) {
                return Ok(tok.clone());
            }
        }
    }
    let tok = match profile.auth_mode {
        AuthMode::ExternalBrowser => login_external_browser(client, base_url, profile).await?,
        _ => login_password_session(client, base_url, profile).await?,
    };
    if !profile.id.is_empty() {
        if let Ok(mut map) = SESSION_CACHE.lock() {
            map.insert(profile.id.clone(), tok.clone());
        }
    }
    Ok(tok)
}

/// Execute SQL via Snowflake SQL REST API v2 (`/api/v2/statements`) using PAT or OAuth Bearer token.
async fn run_sql_api_v2(
    client: &reqwest::Client,
    base_url: &str,
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
) -> Result<(Vec<ColumnDef>, Vec<Vec<Option<String>>>, bool, usize, String), String> {
    let token = profile.access_token.trim();
    if token.is_empty() {
        return Err("Snowflake Programmatic Access Token (PAT) or OAuth token is empty.".into());
    }
    let token_type = if profile.auth_mode == AuthMode::AccessToken {
        "OAUTH"
    } else {
        "PROGRAMMATIC_ACCESS_TOKEN"
    };

    let mut body = json!({
        "statement": sql,
        "timeout": 120,
        "resultSetMetaData": { "format": "jsonv2" }
    });
    let db = database
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!profile.database.trim().is_empty()).then_some(profile.database.trim()));
    if let Some(d) = db {
        body["database"] = json!(d);
    }
    if !profile.schema_name.trim().is_empty() {
        body["schema"] = json!(profile.schema_name.trim());
    }
    if !profile.warehouse.trim().is_empty() {
        body["warehouse"] = json!(profile.warehouse.trim());
    }
    if !profile.role.trim().is_empty() {
        body["role"] = json!(profile.role.trim());
    }

    let endpoint = format!("{}/api/v2/statements", base_url);
    let resp = client
        .post(&endpoint)
        .bearer_auth(token)
        .header("X-Snowflake-Authorization-Token-Type", token_type)
        .header("Accept", "application/json")
        .header("User-Agent", "StreamlineStudio/0.1.0")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Snowflake SQL API request failed: {}", e))?;

    let mut status = resp.status();
    let mut payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid JSON from Snowflake (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        let msg = payload
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Snowflake API error");
        return Err(format!("Snowflake HTTP {}: {}", status.as_u16(), msg));
    }

    let handle = payload
        .get("statementHandle")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Handle HTTP 202 async execution polling
    let poll_start = Instant::now();
    while status.as_u16() == 202 && !handle.is_empty() {
        if poll_start.elapsed() > Duration::from_secs(300) {
            return Err("Snowflake statement timed out after 300s.".into());
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        let poll_url = format!("{}/api/v2/statements/{}", base_url, handle);
        let pr = client
            .get(&poll_url)
            .bearer_auth(token)
            .header("X-Snowflake-Authorization-Token-Type", token_type)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| format!("Snowflake poll failed: {}", e))?;
        status = pr.status();
        payload = pr
            .json()
            .await
            .map_err(|e| format!("Invalid Snowflake poll JSON: {}", e))?;
        if !status.is_success() {
            let msg = payload
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Snowflake query failed");
            return Err(format!("Snowflake HTTP {}: {}", status.as_u16(), msg));
        }
    }

    let columns: Vec<ColumnDef> = payload
        .pointer("/resultSetMetaData/rowType")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|c| ColumnDef {
                    name: c
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("col")
                        .to_string(),
                    data_type: c
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("TEXT")
                        .to_uppercase(),
                })
                .collect()
        })
        .unwrap_or_default();

    let max_keep = if max_rows == 0 { 100_000 } else { max_rows };
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total_read = 0usize;
    let mut truncated = false;

    fn append_data(
        val: &Value,
        rows: &mut Vec<Vec<Option<String>>>,
        total_read: &mut usize,
        truncated: &mut bool,
        max_keep: usize,
    ) {
        if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
            for r in arr {
                *total_read += 1;
                if rows.len() < max_keep {
                    let row = r
                        .as_array()
                        .map(|cells| {
                            cells
                                .iter()
                                .map(|c| {
                                    if c.is_null() {
                                        None
                                    } else if let Some(s) = c.as_str() {
                                        Some(s.to_string())
                                    } else {
                                        Some(c.to_string())
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    rows.push(row);
                } else {
                    *truncated = true;
                }
            }
        }
    }

    append_data(&payload, &mut rows, &mut total_read, &mut truncated, max_keep);

    let num_partitions = payload
        .pointer("/resultSetMetaData/partitionInfo")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(1);

    for p in 1..num_partitions {
        if rows.len() >= max_keep || handle.is_empty() {
            truncated = true;
            break;
        }
        let part_url = format!("{}/api/v2/statements/{}?partition={}", base_url, handle, p);
        let pr = client
            .get(&part_url)
            .bearer_auth(token)
            .header("X-Snowflake-Authorization-Token-Type", token_type)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| format!("Snowflake partition {} failed: {}", p, e))?;
        let pv: Value = pr
            .json()
            .await
            .map_err(|e| format!("Invalid partition {} JSON: {}", p, e))?;
        append_data(&pv, &mut rows, &mut total_read, &mut truncated, max_keep);
    }

    let meta_total = payload
        .pointer("/resultSetMetaData/numRows")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(total_read);
    let final_total = total_read.max(meta_total);
    if final_total > rows.len() {
        truncated = true;
    }

    Ok((columns, rows, truncated, final_total, handle))
}

/// Execute SQL via Snowflake Session API (`/queries/v1/query-request`) for External Browser SSO / Password.
async fn run_session_query(
    client: &reqwest::Client,
    base_url: &str,
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
) -> Result<(Vec<ColumnDef>, Vec<Vec<Option<String>>>, bool, usize, String), String> {
    let mut session_token = get_or_create_session_token(client, base_url, profile).await?;
    let effective_sql = match database.filter(|s| !s.trim().is_empty()) {
        Some(db) if !sql.trim().to_ascii_uppercase().starts_with("USE ") => {
            // Session API executes single statements cleanly; USE DATABASE only when switching explicitly
            let _ = db;
            sql.to_string()
        }
        _ => sql.to_string(),
    };

    for attempt in 0..2 {
        let qurl = format!(
            "{}/queries/v1/query-request?requestId={}",
            base_url,
            uuid::Uuid::new_v4()
        );
        let resp = client
            .post(&qurl)
            .header("Authorization", format!("Snowflake Token=\"{}\"", session_token))
            .header("Accept", "application/snowflake")
            .json(&json!({ "sqlText": effective_sql, "asyncExec": false }))
            .send()
            .await
            .map_err(|e| format!("Snowflake query request failed: {}", e))?;

        let val: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid Snowflake query response: {}", e))?;

        // Handle expired session token (code 390112) by refreshing once
        let code = val.get("code").and_then(|v| v.as_str()).unwrap_or("");
        if code == "390112" && attempt == 0 {
            clear_session_cache(&profile.id);
            session_token = get_or_create_session_token(client, base_url, profile).await?;
            continue;
        }

        if !val.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
            let msg = val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Snowflake query failed");
            return Err(format!("Snowflake error: {}", msg));
        }

        let qid = val
            .pointer("/data/queryId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let columns: Vec<ColumnDef> = val
            .pointer("/data/rowtype")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|c| ColumnDef {
                        name: c
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("col")
                            .to_string(),
                        data_type: c
                            .get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("TEXT")
                            .to_uppercase(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let max_keep = if max_rows == 0 { 100_000 } else { max_rows };
        let mut rows = Vec::new();
        let mut total_read = 0usize;
        let mut truncated = false;
        if let Some(arr) = val.pointer("/data/rowset").and_then(|v| v.as_array()) {
            for r in arr {
                total_read += 1;
                if rows.len() < max_keep {
                    let row = r
                        .as_array()
                        .map(|cells| {
                            cells
                                .iter()
                                .map(|c| {
                                    if c.is_null() {
                                        None
                                    } else if let Some(s) = c.as_str() {
                                        Some(s.to_string())
                                    } else {
                                        Some(c.to_string())
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    rows.push(row);
                } else {
                    truncated = true;
                }
            }
        }
        return Ok((columns, rows, truncated, total_read, qid));
    }

    Err("Snowflake session refresh failed".into())
}

async fn run_statement(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
) -> Result<(Vec<ColumnDef>, Vec<Vec<Option<String>>>, bool, usize, String), String> {
    let base_url = normalize_base_url(profile)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    match profile.auth_mode {
        AuthMode::Pat | AuthMode::AccessToken => {
            run_sql_api_v2(&client, &base_url, profile, database, sql, max_rows).await
        }
        AuthMode::ExternalBrowser | AuthMode::SqlAuth => {
            run_session_query(&client, &base_url, profile, database, sql, max_rows).await
        }
        _ => run_sql_api_v2(&client, &base_url, profile, database, sql, max_rows).await,
    }
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let (_, rows, _, _, _) = run_statement(
        profile,
        None,
        "SELECT CURRENT_VERSION(), CURRENT_DATABASE(), CURRENT_WAREHOUSE(), CURRENT_ROLE()",
        10,
    )
    .await?;
    let ver = rows.first().and_then(|r| r.first()).and_then(|c| c.as_deref()).unwrap_or("Snowflake");
    let db = rows.first().and_then(|r| r.get(1)).and_then(|c| c.as_deref()).unwrap_or("-");
    let wh = rows.first().and_then(|r| r.get(2)).and_then(|c| c.as_deref()).unwrap_or("-");
    Ok(format!("Connected to Snowflake {} (DB: {}, WH: {})", ver, db, wh))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let (cols, rows, _, _, _) = run_statement(profile, None, "SHOW DATABASES", 2000).await?;
    let name_idx = cols
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case("name"))
        .unwrap_or(1);
    let mut dbs: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.get(name_idx).cloned().flatten())
        .collect();
    dbs.sort();
    Ok(dbs)
}

pub async fn list_objects(profile: &ConnectionProfile, database: &str) -> Result<Vec<ObjectItem>, String> {
    let db_q = quote_ident(database);
    let sql = format!(
        "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
         FROM {}.INFORMATION_SCHEMA.TABLES \
         WHERE TABLE_SCHEMA <> 'INFORMATION_SCHEMA' \
         ORDER BY TABLE_TYPE, TABLE_SCHEMA, TABLE_NAME",
        db_q
    );
    let (_, rows, _, _, _) = run_statement(profile, Some(database), &sql, 5000).await?;
    let mut items: Vec<ObjectItem> = Vec::new();
    for r in rows {
        let sch = r.first().and_then(|c| c.clone()).unwrap_or_else(|| "PUBLIC".into());
        let name = match r.get(1).and_then(|c| c.clone()) {
            Some(n) => n,
            None => continue,
        };
        let raw_ty = r.get(2).and_then(|c| c.as_deref()).unwrap_or("BASE TABLE").to_ascii_uppercase();
        let kind = if raw_ty.contains("VIEW") { "VIEW" } else { "TABLE" };
        items.push(ObjectItem {
            schema: sch,
            name,
            kind: kind.to_string(),
        });
    }

    // Stored Procedures & Functions (best effort)
    let proc_sql = format!(
        "SELECT PROCEDURE_SCHEMA, PROCEDURE_NAME FROM {}.INFORMATION_SCHEMA.PROCEDURES WHERE PROCEDURE_SCHEMA <> 'INFORMATION_SCHEMA'",
        db_q
    );
    if let Ok((_, prows, _, _, _)) = run_statement(profile, Some(database), &proc_sql, 1000).await {
        for r in prows {
            if let Some(name) = r.get(1).and_then(|c| c.clone()) {
                let sch = r.first().and_then(|c| c.clone()).unwrap_or_else(|| "PUBLIC".into());
                items.push(ObjectItem { schema: sch, name, kind: "PROCEDURE".into() });
            }
        }
    }
    let fn_sql = format!(
        "SELECT FUNCTION_SCHEMA, FUNCTION_NAME FROM {}.INFORMATION_SCHEMA.FUNCTIONS WHERE FUNCTION_SCHEMA <> 'INFORMATION_SCHEMA'",
        db_q
    );
    if let Ok((_, frows, _, _, _)) = run_statement(profile, Some(database), &fn_sql, 1000).await {
        for r in frows {
            if let Some(name) = r.get(1).and_then(|c| c.clone()) {
                let sch = r.first().and_then(|c| c.clone()).unwrap_or_else(|| "PUBLIC".into());
                items.push(ObjectItem { schema: sch, name, kind: "FUNCTION".into() });
            }
        }
    }

    items.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.schema.cmp(&b.schema)).then(a.name.cmp(&b.name)));
    Ok(items)
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let sql = format!(
        "SELECT COLUMN_NAME, DATA_TYPE, IS_NULLABLE \
         FROM {}.INFORMATION_SCHEMA.COLUMNS \
         WHERE TABLE_SCHEMA = '{}' AND TABLE_NAME = '{}' \
         ORDER BY ORDINAL_POSITION",
        quote_ident(database),
        escape_sql_str(schema),
        escape_sql_str(table)
    );
    let (_, rows, _, _, _) = run_statement(profile, Some(database), &sql, 1000).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let name = r.first()?.clone()?;
            let data_type = r.get(1).and_then(|c| c.clone()).unwrap_or_else(|| "TEXT".into());
            let nullable = r
                .get(2)
                .and_then(|c| c.as_deref())
                .map(|s| !s.eq_ignore_ascii_case("NO"))
                .unwrap_or(true);
            Some(ColumnItem {
                name,
                data_type,
                nullable,
                is_primary_key: false,
            })
        })
        .collect())
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let ddl_kind = match kind {
        "VIEW" => "VIEW",
        "PROCEDURE" => "PROCEDURE",
        "FUNCTION" => "FUNCTION",
        _ => "TABLE",
    };
    let fqn = format!("{}.{}.{}", quote_ident(database), quote_ident(schema), quote_ident(name));
    let sql = format!("SELECT GET_DDL('{}', '{}')", ddl_kind, escape_sql_str(&fqn));
    let (_, rows, _, _, _) = run_statement(profile, Some(database), &sql, 100).await?;
    if let Some(ddl) = rows.first().and_then(|r| r.first()).and_then(|c| c.clone()) {
        if !ddl.trim().is_empty() {
            return Ok(ddl);
        }
    }
    Ok(format!("-- Could not retrieve DDL for {}", fqn))
}

pub async fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let t0 = Instant::now();
    let effective_sql = if estimated_plan {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.to_ascii_uppercase().starts_with("EXPLAIN") {
            trimmed.to_string()
        } else {
            format!("EXPLAIN USING JSON {}", trimmed)
        }
    } else {
        sql.to_string()
    };

    let fetch_cap = if estimated_plan { 100_000 } else { max_rows };
    let (columns, rows, truncated, total_read, qid) =
        run_statement(profile, database, &effective_sql, fetch_cap).await?;
    let elapsed = t0.elapsed().as_millis() as u64;

    if estimated_plan {
        let joined: String = rows
            .iter()
            .filter_map(|r| r.first().and_then(|c| c.as_deref()))
            .collect::<Vec<_>>()
            .join("\n");
        let raw_plan = match (joined.find('{'), joined.rfind('}')) {
            (Some(s), Some(e)) if e >= s => joined[s..=e].to_string(),
            _ => joined,
        };
        let plan_tree = parse_snowflake_explain_json(&raw_plan);
        let messages = vec![
            QueryMessage {
                level: "info".to_string(),
                text: format!("Snowflake EXPLAIN USING JSON [{}] (zero compute scan)", qid),
                line: None,
            },
            QueryMessage {
                level: "info".to_string(),
                text: format!("Completion time: {:.2}s", elapsed as f64 / 1000.0),
                line: None,
            },
        ];
        return Ok(QueryResultPayload {
            result_sets: Vec::new(),
            messages,
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: Some(0),
            plan_xml: if raw_plan.trim().is_empty() { None } else { Some(raw_plan) },
            plan_tree,
            plan_mode: Some("estimated".to_string()),
            missing_indexes: Vec::new(), server_timings: None, dax_plan: None,
        });
    }

    // Actual Execution Plan: query GET_QUERY_OPERATOR_STATS for the just-executed query ID
    let mut plan_xml: Option<String> = None;
    let mut plan_tree: Option<PlanOperator> = None;
    let mut plan_mode: Option<String> = None;
    if actual_plan && !qid.is_empty() {
        let stats_sql = format!(
            "SELECT OPERATOR_ID, PARENT_OPERATORS, OPERATOR_TYPE, OPERATOR_ATTRIBUTES, EXECUTION_TIME_BREAKDOWN, OPERATOR_STATISTICS \
             FROM TABLE(GET_QUERY_OPERATOR_STATS('{}'))",
            escape_sql_str(&qid)
        );
        if let Ok((_, stat_rows, _, _, _)) = run_statement(profile, database, &stats_sql, 5000).await {
            if let Some((tree, raw_json)) = parse_snowflake_operator_stats(&stat_rows, elapsed as f64) {
                plan_tree = Some(tree);
                plan_xml = Some(raw_json);
                plan_mode = Some("actual".to_string());
            }
        }
        // Fallback to EXPLAIN USING JSON if GET_QUERY_OPERATOR_STATS is unavailable on the role
        if plan_tree.is_none() {
            let trimmed = sql.trim().trim_end_matches(';').trim();
            if let Ok((_, erows, _, _, _)) =
                run_statement(profile, database, &format!("EXPLAIN USING JSON {}", trimmed), 100_000).await
            {
                let joined: String = erows
                    .iter()
                    .filter_map(|r| r.first().and_then(|c| c.as_deref()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let raw = match (joined.find('{'), joined.rfind('}')) {
                    (Some(s), Some(e)) if e >= s => joined[s..=e].to_string(),
                    _ => joined,
                };
                plan_tree = parse_snowflake_explain_json(&raw);
                plan_xml = if raw.trim().is_empty() { None } else { Some(raw) };
                plan_mode = Some("estimated".to_string());
            }
        }
    }

    let messages = vec![
        QueryMessage {
            level: "info".to_string(),
            text: format!(
                "Snowflake Query {}: {} rows returned{}",
                qid,
                total_read,
                if truncated {
                    format!(" (displaying first {})", rows.len())
                } else {
                    String::new()
                }
            ),
            line: None,
        },
        QueryMessage {
            level: "info".to_string(),
            text: format!("Completion time: {:.2}s", elapsed as f64 / 1000.0),
            line: None,
        },
    ];

    Ok(QueryResultPayload {
        result_sets: vec![ResultSetGrid {
            columns,
            rows,
            truncated,
            total_rows_read: total_read,
        }],
        messages,
        execution_ms: elapsed,
        engine_ms: Some(elapsed as i64),
        data_scanned_bytes: None,
        plan_xml,
        plan_tree,
        plan_mode,
        missing_indexes: Vec::new(), server_timings: None, dax_plan: None,
    })
}

pub async fn kill_session(profile: &ConnectionProfile, query_id: &str) -> Result<String, String> {
    let qid = query_id.trim();
    if qid.is_empty()
        || qid.len() > 128
        || !qid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("Invalid Snowflake Query ID.".into());
    }
    let _ = run_statement(
        profile,
        None,
        &format!("SELECT SYSTEM$CANCEL_QUERY('{}')", qid),
        10,
    )
    .await?;
    Ok(format!("Cancelled Snowflake query {}", qid))
}

pub async fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let sql = "SELECT QUERY_ID, EXECUTION_STATUS, USER_NAME, DATABASE_NAME, QUERY_TYPE, '', '', TOTAL_ELAPSED_TIME, TOTAL_ELAPSED_TIME, SUBSTR(QUERY_TEXT, 1, 500) FROM TABLE(INFORMATION_SCHEMA.QUERY_HISTORY(RESULT_LIMIT => 50)) ORDER BY START_TIME DESC";
    let (_, rows, _, _, _) = run_statement(profile, None, sql, 50).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let s = |i: usize| r.get(i).and_then(|c| c.clone()).unwrap_or_default();
            let n = |i: usize| s(i).parse::<i64>().unwrap_or(0);
            ActiveSessionItem {
                session_id: s(0),
                status: s(1),
                login_name: s(2),
                database_name: s(3),
                command: s(4),
                wait_type: s(5),
                blocking_session_id: s(6),
                cpu_ms: n(7),
                elapsed_ms: n(8),
                sql_text: s(9),
            }
        })
        .collect())
}

/// Parse Snowflake `EXPLAIN USING JSON` into our unified `PlanOperator` tree.
pub fn parse_snowflake_explain_json(raw: &str) -> Option<PlanOperator> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end < start {
        return None;
    }
    let val: Value = serde_json::from_str(&raw[start..=end]).ok()?;
    let ops_arr = val
        .get("Operations")
        .and_then(|v| v.as_array())
        .and_then(|outer| outer.first())
        .and_then(|inner| inner.as_array())?;

    if ops_arr.is_empty() {
        return None;
    }

    let mut by_id: HashMap<i64, &Value> = HashMap::new();
    let mut children_map: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut root_id: Option<i64> = None;
    let mut total_bytes = 0.0f64;

    for op in ops_arr {
        let id = op.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        by_id.insert(id, op);
        let bytes = op.get("bytesAssigned").and_then(|v| v.as_f64()).unwrap_or(0.0);
        total_bytes += bytes;

        let parents: Vec<i64> = op
            .get("parentOperators")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
            .unwrap_or_default();
        if parents.is_empty() && root_id.is_none() {
            root_id = Some(id);
        }
        for p in parents {
            children_map.entry(p).or_default().push(id);
        }
    }

    let root = root_id.or_else(|| ops_arr.first().and_then(|v| v.get("id").and_then(|x| x.as_i64())))?;

    fn build_node(
        id: i64,
        by_id: &HashMap<i64, &Value>,
        children_map: &HashMap<i64, Vec<i64>>,
        total_bytes: f64,
        visited: &mut HashSet<i64>,
    ) -> Option<PlanOperator> {
        if !visited.insert(id) {
            return None;
        }
        let op = *by_id.get(&id)?;
        let physical_op = op
            .get("operation")
            .and_then(|v| v.as_str())
            .unwrap_or("Operator")
            .to_string();

        let object_name = op
            .get("objects")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let logical_op = if let Some(exprs) = op.get("expressions").and_then(|v| v.as_array()) {
            let joined: Vec<&str> = exprs.iter().filter_map(|e| e.as_str()).take(2).collect();
            if joined.is_empty() {
                physical_op.clone()
            } else {
                let s = joined.join(", ");
                if s.chars().count() > 44 {
                    format!("{}...", s.chars().take(44).collect::<String>())
                } else {
                    s
                }
            }
        } else if let Some(parts) = op.get("partitionsAssigned").and_then(|v| v.as_u64()) {
            format!("Partitions: {}", parts)
        } else {
            physical_op.clone()
        };

        let bytes = op.get("bytesAssigned").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let pct = if total_bytes > 0.0 {
            (bytes / total_bytes) * 100.0
        } else {
            0.0
        };
        let rows = op
            .get("partitionsAssigned")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);

        let mut children = Vec::new();
        if let Some(cids) = children_map.get(&id) {
            for &cid in cids {
                if let Some(ch) = build_node(cid, by_id, children_map, total_bytes, visited) {
                    children.push(ch);
                }
            }
        }

        Some(PlanOperator {
            id: id.to_string(),
            physical_op,
            logical_op,
            estimated_cost_pct: pct,
            subtree_cost: bytes,
            estimated_rows: rows,
            actual_rows: None,
            actual_elapsed_ms: None,
            actual_cpu_ms: None,
            object_name,
            children,
        })
    }

    let mut visited = HashSet::new();
    build_node(root, &by_id, &children_map, total_bytes, &mut visited)
}

/// Parse rows returned by Snowflake `TABLE(GET_QUERY_OPERATOR_STATS('<qid>'))` into an actual execution tree.
pub fn parse_snowflake_operator_stats(
    rows: &[Vec<Option<String>>],
    total_elapsed_ms: f64,
) -> Option<(PlanOperator, String)> {
    if rows.is_empty() {
        return None;
    }
    struct RawOp {
        id: i64,
        op_type: String,
        object_name: Option<String>,
        overall_pct: f64,
        output_rows: Option<f64>,
    }

    let mut by_id: HashMap<i64, RawOp> = HashMap::new();
    let mut children_map: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut root_id: Option<i64> = None;
    let mut raw_records: Vec<Value> = Vec::new();

    for r in rows {
        let id = r.first().and_then(|c| c.as_deref()).and_then(|s| s.parse::<i64>().ok())?;
        let parents_raw = r.get(1).and_then(|c| c.as_deref()).unwrap_or("[]");
        let parents: Vec<i64> = serde_json::from_str::<Vec<i64>>(parents_raw).unwrap_or_default();
        let op_type = r
            .get(2)
            .and_then(|c| c.clone())
            .unwrap_or_else(|| "Operator".into());
        let attrs_val: Value = r
            .get(3)
            .and_then(|c| c.as_deref())
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);
        let time_val: Value = r
            .get(4)
            .and_then(|c| c.as_deref())
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);
        let stats_val: Value = r
            .get(5)
            .and_then(|c| c.as_deref())
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);

        let object_name = attrs_val
            .get("table_name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let overall_pct = time_val
            .get("overall_percentage")
            .and_then(|v| v.as_f64())
            .map(|p| (p * 100.0).clamp(0.0, 100.0))
            .unwrap_or(0.0);
        let output_rows = stats_val
            .pointer("/io/rows_produced")
            .or_else(|| stats_val.get("output_rows"))
            .and_then(|v| v.as_f64());

        if parents.is_empty() && root_id.is_none() {
            root_id = Some(id);
        }
        for p in &parents {
            children_map.entry(*p).or_default().push(id);
        }

        raw_records.push(json!({
            "operator_id": id,
            "parent_operators": parents,
            "operator_type": op_type,
            "attributes": attrs_val,
            "execution_time_breakdown": time_val,
            "operator_statistics": stats_val,
        }));

        by_id.insert(
            id,
            RawOp {
                id,
                op_type,
                object_name,
                overall_pct,
                output_rows,
            },
        );
    }

    let root = root_id.or_else(|| by_id.keys().copied().min())?;

    fn build(
        id: i64,
        by_id: &HashMap<i64, RawOp>,
        children_map: &HashMap<i64, Vec<i64>>,
        total_elapsed_ms: f64,
        visited: &mut HashSet<i64>,
    ) -> Option<PlanOperator> {
        if !visited.insert(id) {
            return None;
        }
        let op = by_id.get(&id)?;
        let mut children = Vec::new();
        if let Some(cids) = children_map.get(&id) {
            for &cid in cids {
                if let Some(ch) = build(cid, by_id, children_map, total_elapsed_ms, visited) {
                    children.push(ch);
                }
            }
        }
        let est_ms = if total_elapsed_ms > 0.0 && op.overall_pct > 0.0 {
            Some(total_elapsed_ms * (op.overall_pct / 100.0))
        } else {
            None
        };
        Some(PlanOperator {
            id: op.id.to_string(),
            physical_op: op.op_type.clone(),
            logical_op: op.op_type.clone(),
            estimated_cost_pct: op.overall_pct,
            subtree_cost: op.overall_pct,
            estimated_rows: op.output_rows.unwrap_or(0.0),
            actual_rows: op.output_rows,
            actual_elapsed_ms: est_ms,
            actual_cpu_ms: None,
            object_name: op.object_name.clone(),
            children,
        })
    }

    let mut visited = HashSet::new();
    let tree = build(root, &by_id, &children_map, total_elapsed_ms, &mut visited)?;
    let raw_json = serde_json::to_string_pretty(&json!({ "operator_stats": raw_records })).ok()?;
    Some((tree, raw_json))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_snowflake_explain_using_json() {
        let sample = r#"{
          "GlobalStats": { "partitionsTotal": 12, "partitionsAssigned": 10, "bytesAssigned": 1000000 },
          "Operations": [[
            { "id": 0, "operation": "Result", "expressions": ["ID", "TOTAL"] },
            { "id": 1, "operation": "InnerJoin", "parentOperators": [0], "expressions": ["O.CUST_ID = C.ID"] },
            { "id": 2, "operation": "TableScan", "parentOperators": [1], "objects": ["PROD.SILVER.ORDERS"], "partitionsAssigned": 8, "bytesAssigned": 800000 },
            { "id": 3, "operation": "TableScan", "parentOperators": [1], "objects": ["PROD.SILVER.CUSTOMERS"], "partitionsAssigned": 2, "bytesAssigned": 200000 }
          ]]
        }"#;

        let tree = parse_snowflake_explain_json(sample).expect("should parse Snowflake EXPLAIN JSON");
        assert_eq!(tree.physical_op, "Result");
        assert_eq!(tree.children.len(), 1);
        let join = &tree.children[0];
        assert_eq!(join.physical_op, "InnerJoin");
        assert_eq!(join.children.len(), 2);
        assert_eq!(join.children[0].object_name.as_deref(), Some("PROD.SILVER.ORDERS"));
        assert!((join.children[0].estimated_cost_pct - 80.0).abs() < 0.1);
        assert_eq!(join.children[1].object_name.as_deref(), Some("PROD.SILVER.CUSTOMERS"));
        assert!((join.children[1].estimated_cost_pct - 20.0).abs() < 0.1);
    }

    #[test]
    fn parses_snowflake_actual_operator_stats() {
        let rows = vec![
            vec![
                Some("0".into()),
                Some("[]".into()),
                Some("Result".into()),
                Some("{}".into()),
                Some(r#"{"overall_percentage": 0.1}"#.into()),
                Some(r#"{"output_rows": 42}"#.into()),
            ],
            vec![
                Some("1".into()),
                Some("[0]".into()),
                Some("TableScan".into()),
                Some(r#"{"table_name": "PROD.SILVER.ORDERS"}"#.into()),
                Some(r#"{"overall_percentage": 0.9}"#.into()),
                Some(r#"{"output_rows": 4200}"#.into()),
            ],
        ];
        let (tree, raw) = parse_snowflake_operator_stats(&rows, 500.0).expect("should parse stats");
        assert_eq!(tree.physical_op, "Result");
        assert_eq!(tree.actual_rows, Some(42.0));
        assert_eq!(tree.children.len(), 1);
        assert_eq!(tree.children[0].object_name.as_deref(), Some("PROD.SILVER.ORDERS"));
        assert_eq!(tree.children[0].actual_rows, Some(4200.0));
        assert!((tree.children[0].estimated_cost_pct - 90.0).abs() < 0.1);
        assert!(raw.contains("PROD.SILVER.ORDERS"));
    }

    #[tokio::test]
    async fn mock_snowflake_sql_api_v2_async_poll_and_partitions() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for step in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let (status_line, body) = match step {
                    0 => (
                        "HTTP/1.1 202 Accepted",
                        json!({
                            "code": "333334",
                            "statementHandle": "sf-handle-99",
                            "message": "Asynchronous execution in progress."
                        })
                        .to_string(),
                    ),
                    1 => (
                        "HTTP/1.1 200 OK",
                        json!({
                            "statementHandle": "sf-handle-99",
                            "resultSetMetaData": {
                                "numRows": 2,
                                "rowType": [
                                    { "name": "ID", "type": "fixed" },
                                    { "name": "NAME", "type": "text" }
                                ],
                                "partitionInfo": [
                                    { "rowCount": 1 },
                                    { "rowCount": 1 }
                                ]
                            },
                            "data": [["1", "SnowflakePart0"]]
                        })
                        .to_string(),
                    ),
                    _ => (
                        "HTTP/1.1 200 OK",
                        json!({
                            "data": [["2", "SnowflakePart1"]]
                        })
                        .to_string(),
                    ),
                };
                let resp = format!(
                    "{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status_line,
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let profile = ConnectionProfile {
            id: "sf-mock".into(),
            name: "Mock Snowflake".into(),
            group: String::new(),
            engine: EngineKind::Snowflake,
            auth_mode: AuthMode::Pat,
            host: format!("http://{}", addr),
            port: 443,
            database: "PROD".into(),
            username: String::new(),
            password: String::new(),
            access_token: "sf-pat-secret".into(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: String::new(),
            workgroup: String::new(),
            s3_output_location: String::new(),
            result_fetcher: String::new(),
            account: "xy12345.ap-southeast-2".into(),
            warehouse: "COMPUTE_WH".into(),
            role: "SYSADMIN".into(),
            schema_name: "PUBLIC".into(),
            http_path: String::new(),
            tenant_id: String::new(),
            aws_sso_start_url: String::new(),
            aws_sso_region: String::new(),
            aws_sso_account_id: String::new(),
            aws_sso_role_name: String::new(),
            file_path: String::new(),
            project_id: String::new(),
            location: String::new(),
            service_account_json: String::new(),
            google_client_id: String::new(),
            google_client_secret: String::new(),
            ssl_mode: String::new(),
            ssh_enabled: false,
            ssh_host: String::new(),
            ssh_port: 22,
            ssh_user: String::new(),
            ssh_password: String::new(),
            ssh_key_path: String::new(),
            ssh_passphrase: String::new(),
        };

        let res = execute_query(&profile, Some("PROD"), "SELECT ID, NAME FROM ORDERS", 100, false, false)
            .await
            .expect("mock snowflake query should succeed");
        assert_eq!(res.result_sets[0].rows.len(), 2);
        assert_eq!(res.result_sets[0].rows[0][1].as_deref(), Some("SnowflakePart0"));
        assert_eq!(res.result_sets[0].rows[1][1].as_deref(), Some("SnowflakePart1"));
        server.await.unwrap();
    }
}
