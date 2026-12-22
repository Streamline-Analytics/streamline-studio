//! Pure-Rust ClickHouse HTTP interface engine (`reqwest`, zero C deps).
//! Supports HTTPS/HTTP, Basic Auth / X-ClickHouse-Key, Object Explorer (`system.databases`,
//! `system.tables`, `system.columns`), DDL (`SHOW CREATE TABLE`), `EXPLAIN PLAN` / `EXPLAIN PIPELINE`,
//! and Activity Monitor (`system.processes` + `KILL QUERY`).

use crate::models::{
    ActiveSessionItem, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem, PlanOperator,
    QueryMessage, QueryResultPayload, ResultSetGrid,
};
use serde_json::Value;
use std::time::{Duration, Instant};

fn escape_bt(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

fn escape_lit(s: &str) -> String {
    s.replace('\'', "''")
}

fn endpoint_url(profile: &ConnectionProfile) -> Result<String, String> {
    let raw = profile.host.trim();
    if raw.is_empty() {
        return Ok("http://127.0.0.1:8123".to_string());
    }
    if raw.starts_with("https://") || raw.starts_with("http://") {
        return Ok(raw.trim_end_matches('/').to_string());
    }
    let port = if profile.port == 0 || profile.port == 1433 {
        if profile.ssl_mode.eq_ignore_ascii_case("disable") {
            8123
        } else {
            8443
        }
    } else {
        profile.port
    };
    let scheme = if profile.ssl_mode.eq_ignore_ascii_case("disable")
        || matches!(raw, "localhost" | "127.0.0.1") && port == 8123
    {
        "http"
    } else {
        "https"
    };
    Ok(format!("{}://{}:{}", scheme, raw, port))
}

fn http_client(profile: &ConnectionProfile) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder().timeout(Duration::from_secs(60));
    if profile.trust_server_certificate {
        b = b.danger_accept_invalid_certs(true);
    }
    b.build().map_err(|e| format!("HTTP client error: {}", e))
}

async fn run_raw(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
) -> Result<String, String> {
    let base = endpoint_url(profile)?;
    let client = http_client(profile)?;
    let mut req = client.post(format!("{}/", base)).body(sql.to_string());

    if let Some(db) = database.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("X-ClickHouse-Database", db);
    } else if !profile.database.trim().is_empty() {
        req = req.header("X-ClickHouse-Database", profile.database.trim());
    }

    if !profile.username.trim().is_empty() {
        req = req.header("X-ClickHouse-User", profile.username.trim());
    }
    if !profile.password.is_empty() {
        req = req.header("X-ClickHouse-Key", &profile.password);
    } else if !profile.access_token.is_empty() {
        req = req.header("X-ClickHouse-Key", &profile.access_token);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("ClickHouse request failed: {}", e))?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("ClickHouse error ({}): {}", status, text.trim()));
    }
    Ok(text)
}

async fn run_json_compact(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
) -> Result<Value, String> {
    let q = format!("{} FORMAT JSONCompact", sql.trim().trim_end_matches(';'));
    let text = run_raw(profile, database, &q).await?;
    serde_json::from_str(&text)
        .map_err(|e| format!("ClickHouse JSON parse failed: {} (body: {})", e, &text[..text.len().min(200)]))
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let ver = run_raw(profile, None, "SELECT version()").await?;
    Ok(format!("Connected: ClickHouse {}", ver.trim()))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let v = run_json_compact(
        profile,
        None,
        "SELECT name FROM system.databases WHERE name NOT IN ('INFORMATION_SCHEMA', 'information_schema') ORDER BY name",
    )
    .await?;
    Ok(v.get("data")
        .and_then(|d| d.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|r| r.as_array()?.first()?.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<Vec<ObjectItem>, String> {
    let q = format!(
        "SELECT database, name, engine FROM system.tables WHERE database = '{}' ORDER BY name",
        escape_lit(database)
    );
    let v = run_json_compact(profile, Some(database), &q).await?;
    Ok(v.get("data")
        .and_then(|d| d.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let arr = r.as_array()?;
                    let schema = arr.first()?.as_str()?.to_string();
                    let name = arr.get(1)?.as_str()?.to_string();
                    let eng = arr.get(2)?.as_str().unwrap_or("");
                    let kind = if eng.to_uppercase().contains("VIEW") {
                        "VIEW"
                    } else {
                        "TABLE"
                    };
                    Some(ObjectItem {
                        schema,
                        name,
                        kind: kind.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    _schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let q = format!(
        "SELECT name, type, is_in_primary_key FROM system.columns \
         WHERE database = '{}' AND table = '{}' ORDER BY position",
        escape_lit(database),
        escape_lit(table)
    );
    let v = run_json_compact(profile, Some(database), &q).await?;
    Ok(v.get("data")
        .and_then(|d| d.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let arr = r.as_array()?;
                    let name = arr.first()?.as_str()?.to_string();
                    let dt = arr.get(1)?.as_str().unwrap_or("String").to_string();
                    let is_pk = arr.get(2).and_then(|x| x.as_u64()).unwrap_or(0) == 1;
                    Some(ColumnItem {
                        nullable: dt.starts_with("Nullable("),
                        name,
                        data_type: dt,
                        is_primary_key: is_pk,
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    _schema: &str,
    name: &str,
) -> Result<String, String> {
    let q = format!("SHOW CREATE TABLE {}.{}", escape_bt(database), escape_bt(name));
    run_raw(profile, Some(database), &q).await
}

pub fn parse_clickhouse_explain_text(raw: &str) -> Option<PlanOperator> {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let children: Vec<PlanOperator> = lines
        .iter()
        .skip(1)
        .take(30)
        .enumerate()
        .map(|(i, l)| PlanOperator {
            id: format!("ch-{}", i + 1),
            physical_op: l.trim().to_string(),
            logical_op: "ClickHouse Plan Step".to_string(),
            estimated_cost_pct: 0.0,
            subtree_cost: 0.0,
            estimated_rows: 0.0,
            actual_rows: None,
            actual_elapsed_ms: None,
            actual_cpu_ms: None,
            object_name: None,
            children: vec![],
        })
        .collect();
    Some(PlanOperator {
        id: "ch-root".to_string(),
        physical_op: lines[0].trim().to_string(),
        logical_op: "ClickHouse Execution Plan".to_string(),
        estimated_cost_pct: 100.0,
        subtree_cost: 0.0,
        estimated_rows: 0.0,
        actual_rows: None,
        actual_elapsed_ms: None,
        actual_cpu_ms: None,
        object_name: None,
        children,
    })
}

pub async fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let start = Instant::now();
    let trimmed = sql.trim().trim_end_matches(';');

    if estimated_plan || actual_plan {
        let q = if actual_plan {
            format!("EXPLAIN PIPELINE {}", trimmed)
        } else {
            format!("EXPLAIN PLAN actions = 1 {}", trimmed)
        };
        let raw = run_raw(profile, database, &q).await?;
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "ClickHouse {} plan generated in {} ms (does not execute query or emit runtime row counts).",
                    if actual_plan { "EXPLAIN PIPELINE" } else { "EXPLAIN PLAN (estimated)" },
                    elapsed
                ),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_tree: parse_clickhouse_explain_text(&raw),
            plan_xml: Some(raw),
            plan_mode: Some(if actual_plan { "pipeline" } else { "estimated" }.to_string()),
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let upper = trimmed.to_ascii_uppercase();
    let returns_rows = upper.starts_with("SELECT")
        || upper.starts_with("WITH")
        || upper.starts_with("SHOW")
        || upper.starts_with("DESCRIBE")
        || upper.starts_with("DESC ")
        || upper.starts_with("EXPLAIN");

    if !returns_rows {
        let out = run_raw(profile, database, trimmed).await?;
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: if out.trim().is_empty() {
                    format!("ClickHouse command completed in {} ms.", elapsed)
                } else {
                    out.trim().to_string()
                },
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: None,
            plan_tree: None,
            plan_mode: None,
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let body = run_json_compact(profile, database, trimmed).await?;
    let elapsed = start.elapsed().as_millis() as u64;

    let cols: Vec<ColumnDef> = body
        .get("meta")
        .and_then(|m| m.as_array())
        .map(|arr| {
            arr.iter()
                .map(|c| ColumnDef {
                    name: c.get("name").and_then(|v| v.as_str()).unwrap_or("col").to_string(),
                    data_type: c.get("type").and_then(|v| v.as_str()).unwrap_or("String").to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    let mut rows = Vec::new();
    let mut total: usize = 0;
    if let Some(data) = body.get("data").and_then(|d| d.as_array()) {
        total = data.len();
        for r in data.iter().take(max_rows) {
            if let Some(arr) = r.as_array() {
                rows.push(
                    arr.iter()
                        .map(|cell| {
                            if cell.is_null() {
                                None
                            } else if let Some(s) = cell.as_str() {
                                Some(s.to_string())
                            } else {
                                Some(cell.to_string())
                            }
                        })
                        .collect(),
                );
            }
        }
    }

    let bytes_read = body
        .pointer("/statistics/bytes_read")
        .and_then(|v| v.as_i64());

    Ok(QueryResultPayload {
        result_sets: vec![ResultSetGrid {
            columns: cols,
            truncated: total > rows.len(),
            total_rows_read: total,
            rows,
        }],
        messages: vec![QueryMessage {
            level: "info".to_string(),
            text: format!("ClickHouse returned {} row(s) in {} ms.", total, elapsed),
            line: None,
        }],
        execution_ms: elapsed,
        engine_ms: Some(elapsed as i64),
        data_scanned_bytes: bytes_read,
        plan_xml: None,
        plan_tree: None,
        plan_mode: None,
        missing_indexes: vec![], server_timings: None, dax_plan: None,
    })
}

pub async fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let v = run_json_compact(
        profile,
        None,
        "SELECT query_id, user, current_database, elapsed, query FROM system.processes ORDER BY elapsed DESC LIMIT 100",
    )
    .await?;
    Ok(v.get("data")
        .and_then(|d| d.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let arr = r.as_array()?;
                    let secs = arr.get(3).and_then(|x| x.as_f64()).unwrap_or(0.0);
                    Some(ActiveSessionItem {
                        session_id: arr.first()?.as_str()?.to_string(),
                        status: "RUNNING".to_string(),
                        login_name: arr.get(1)?.as_str().unwrap_or("").to_string(),
                        database_name: arr.get(2)?.as_str().unwrap_or("").to_string(),
                        command: "QUERY".to_string(),
                        wait_type: String::new(),
                        blocking_session_id: String::new(),
                        cpu_ms: 0,
                        elapsed_ms: (secs * 1000.0) as i64,
                        sql_text: arr.get(4)?.as_str().unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

pub async fn kill_session(profile: &ConnectionProfile, query_id: &str) -> Result<String, String> {
    let q = format!(
        "KILL QUERY WHERE query_id = '{}' SYNC",
        escape_lit(query_id.trim())
    );
    run_raw(profile, None, &q).await?;
    Ok(format!("Killed ClickHouse query {}", query_id.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AuthMode, EngineKind};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[tokio::test]
    async fn mock_clickhouse_json_compact_query() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let body = r#"{"meta":[{"name":"cnt","type":"UInt64"}],"data":[[1234]],"statistics":{"bytes_read":4096}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let profile = ConnectionProfile {
            id: "ch-test".to_string(),
            name: "CH Mock".to_string(),
            group: String::new(),
            engine: EngineKind::Clickhouse,
            auth_mode: AuthMode::SqlAuth,
            host: format!("http://127.0.0.1:{}", port),
            port,
            database: "default".to_string(),
            username: "default".to_string(),
            password: String::new(),
            access_token: String::new(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: String::new(),
            workgroup: String::new(),
            s3_output_location: String::new(),
            result_fetcher: String::new(),
            account: String::new(),
            warehouse: String::new(),
            role: String::new(),
            schema_name: String::new(),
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
            ssl_mode: "disable".to_string(),
            ssh_enabled: false,
            ssh_host: String::new(),
            ssh_port: 22,
            ssh_user: String::new(),
            ssh_password: String::new(),
            ssh_key_path: String::new(),
            ssh_passphrase: String::new(),
        };

        let res = execute_query(&profile, Some("default"), "SELECT count() AS cnt FROM hits", 100, false, false)
            .await
            .unwrap();
        assert_eq!(res.result_sets[0].rows[0][0].as_deref(), Some("1234"));
        assert_eq!(res.data_scanned_bytes, Some(4096));
    }
}
