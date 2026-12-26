//! Pure-Rust Trino / Starburst / Presto HTTP Statement API (`/v1/statement`) engine.
//! Supports Basic Auth, Bearer Token, and local dev `X-Trino-User`, full Object Explorer,
//! View/Table DDL (`SHOW CREATE VIEW/TABLE`), Estimated JSON Plans (reusing Athena's Trino
//! JSON plan tree parser!), `EXPLAIN ANALYZE`, and live Activity Monitor (`system.runtime.queries`).

use crate::athena::parse_athena_plan_json;
use crate::models::{
    ActiveSessionItem, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem, PlanOperator,
    QueryMessage, QueryResultPayload, ResultSetGrid,
};
use serde_json::Value;
use std::time::{Duration, Instant};

fn escape_dq(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn escape_lit(s: &str) -> String {
    s.replace('\'', "''")
}

fn endpoint_url(profile: &ConnectionProfile) -> Result<String, String> {
    let raw = profile.host.trim();
    if raw.is_empty() {
        return Ok("http://127.0.0.1:8080".to_string());
    }
    if raw.starts_with("https://") || raw.starts_with("http://") {
        return Ok(raw.trim_end_matches('/').to_string());
    }
    let port = if profile.port == 0 || profile.port == 1433 {
        if profile.ssl_mode.eq_ignore_ascii_case("disable") {
            8080
        } else {
            443
        }
    } else {
        profile.port
    };
    let scheme = if profile.ssl_mode.eq_ignore_ascii_case("disable")
        || matches!(raw, "localhost" | "127.0.0.1") && port == 8080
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

fn attach_auth(
    req: reqwest::RequestBuilder,
    profile: &ConnectionProfile,
) -> reqwest::RequestBuilder {
    let user = if profile.username.trim().is_empty() {
        "streamline"
    } else {
        profile.username.trim()
    };
    let mut r = req.header("X-Trino-User", user).header("X-Trino-Source", "streamline-studio");
    if !profile.access_token.trim().is_empty() {
        r = r.bearer_auth(profile.access_token.trim());
    } else if !profile.password.is_empty() {
        r = r.basic_auth(user, Some(&profile.password));
    }
    r
}

async fn run_statement(
    profile: &ConnectionProfile,
    schema: Option<&str>,
    sql: &str,
    max_rows: usize,
) -> Result<(Vec<ColumnDef>, Vec<Vec<Option<String>>>, usize, Option<i64>), String> {
    let base = endpoint_url(profile)?;
    let client = http_client(profile)?;

    let mut req = attach_auth(
        client.post(format!("{}/v1/statement", base)).body(sql.trim().trim_end_matches(';').to_string()),
        profile,
    );
    let catalog = if profile.catalog.trim().is_empty() {
        "memory"
    } else {
        profile.catalog.trim()
    };
    req = req.header("X-Trino-Catalog", catalog);
    let effective_schema = schema
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = profile.database.trim();
            if d.is_empty() { None } else { Some(d) }
        });
    if let Some(sc) = effective_schema {
        req = req.header("X-Trino-Schema", sc);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Trino request failed: {}", e))?;
    let status = resp.status();
    let mut body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Trino response parse failed ({}): {}", status, e))?;
    if !status.is_success() {
        return Err(format!("Trino HTTP {}: {}", status, body));
    }

    let mut cols: Vec<ColumnDef> = Vec::new();
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total: usize = 0;
    let mut scanned_bytes: Option<i64> = None;

    let mut completed = false;
    let mut last_next_uri: Option<String> = None;

    for poll_idx in 0..=300 {
        if let Some(err) = body.get("error") {
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Trino query failed");
            return Err(format!("Trino error: {}", msg));
        }

        if cols.is_empty() {
            if let Some(c_arr) = body.get("columns").and_then(|v| v.as_array()) {
                for c in c_arr {
                    cols.push(ColumnDef {
                        name: c.get("name").and_then(|v| v.as_str()).unwrap_or("col").to_string(),
                        data_type: c.get("type").and_then(|v| v.as_str()).unwrap_or("varchar").to_string(),
                    });
                }
            }
        }

        if let Some(data) = body.get("data").and_then(|v| v.as_array()) {
            for r in data {
                total += 1;
                if rows.len() < max_rows {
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
        }

        if let Some(b) = body.pointer("/stats/processedBytes").and_then(|v| v.as_i64()) {
            scanned_bytes = Some(b);
        }

        let Some(next_uri) = body.get("nextUri").and_then(|v| v.as_str()).map(String::from) else {
            completed = true;
            last_next_uri = None;
            break;
        };
        last_next_uri = Some(next_uri.clone());
        // Stop polling after 300 follow-up polls without dropping the last fetched response (H15)
        if poll_idx == 300 {
            break;
        }

        let r2 = attach_auth(client.get(&next_uri), profile)
            .send()
            .await
            .map_err(|e| format!("Trino poll failed: {}", e))?;
        let st2 = r2.status();
        body = r2
            .json()
            .await
            .map_err(|e| format!("Trino poll parse failed ({}): {}", st2, e))?;
        if !st2.is_success() {
            return Err(format!("Trino poll HTTP {}: {}", st2, body));
        }
    }

    if !completed {
        // H15 & N03: Never silently return partial rows as success when polling deadline expires.
        // Attempt coordinator DELETE cancellation and report exact confirmed/failed/unknown status!
        let cancel_note = if let Some(cancel_uri) = last_next_uri {
            match attach_auth(client.delete(&cancel_uri), profile).send().await {
                Ok(resp) if resp.status().is_success() => {
                    format!("cancellation confirmed by coordinator (HTTP {})", resp.status().as_u16())
                }
                Ok(resp) => {
                    format!(
                        "cancellation FAILED/rejected by coordinator (HTTP {}) — query may still be running",
                        resp.status().as_u16()
                    )
                }
                Err(e) => {
                    format!("cancellation status UNKNOWN (DELETE failed: {})", e)
                }
            }
        } else {
            "cancellation status UNKNOWN (no nextUri available)".to_string()
        };
        return Err(format!(
            "Trino query timed out after 300 poll cycles before completing ({} partial row(s) discarded; {}).",
            total, cancel_note
        ));
    }

    Ok((cols, rows, total, scanned_bytes))
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let (_, rows, _, _) = run_statement(profile, None, "SELECT 1", 1).await?;
    Ok(format!("Connected to Trino ({} probe row)", rows.len()))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let (_, rows, _, _) = run_statement(profile, None, "SHOW SCHEMAS", 500).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .filter(|s| s != "information_schema")
        .collect())
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    schema: &str,
) -> Result<Vec<ObjectItem>, String> {
    let q = format!(
        "SELECT table_schema, table_name, table_type FROM information_schema.tables \
         WHERE table_schema = '{}' ORDER BY table_name",
        escape_lit(schema)
    );
    let (_, rows, _, _) = run_statement(profile, Some(schema), &q, 1000).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let s = r.first()?.clone()?;
            let name = r.get(1)?.clone()?;
            let ttype = r.get(2)?.clone().unwrap_or_default();
            let kind = if ttype.to_uppercase().contains("VIEW") {
                "VIEW"
            } else {
                "TABLE"
            };
            Some(ObjectItem {
                schema: s,
                name,
                kind: kind.to_string(),
            })
        })
        .collect())
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let q = format!(
        "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
         WHERE table_schema = '{}' AND table_name = '{}' ORDER BY ordinal_position",
        escape_lit(schema),
        escape_lit(table)
    );
    let (_, rows, _, _) = run_statement(profile, Some(schema), &q, 500).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            Some(ColumnItem {
                name: r.first()?.clone()?,
                data_type: r.get(1)?.clone().unwrap_or_else(|| "varchar".to_string()),
                nullable: r
                    .get(2)
                    .and_then(|x| x.as_deref())
                    .map(|v| v.eq_ignore_ascii_case("YES"))
                    .unwrap_or(true),
                is_primary_key: false,
            })
        })
        .collect())
}

pub async fn script_object(
    profile: &ConnectionProfile,
    schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let fq = format!("{}.{}", escape_dq(schema), escape_dq(name));
    let q = if kind.eq_ignore_ascii_case("VIEW") {
        format!("SHOW CREATE VIEW {}", fq)
    } else {
        format!("SHOW CREATE TABLE {}", fq)
    };
    let (_, rows, _, _) = run_statement(profile, Some(schema), &q, 10).await?;
    let ddl = rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .collect::<Vec<_>>()
        .join("\n");
    if ddl.is_empty() {
        Err(format!("No DDL returned for {}", fq))
    } else {
        Ok(ddl)
    }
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
            format!("EXPLAIN ANALYZE {}", trimmed)
        } else {
            format!("EXPLAIN (FORMAT JSON) {}", trimmed)
        };
        let (_, rows, _, scanned) = run_statement(profile, database, &q, 5000).await?;
        let raw = rows
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect::<Vec<_>>()
            .join("\n");
        let tree = if !actual_plan {
            parse_athena_plan_json(&raw)
        } else {
            Some(PlanOperator {
                id: "trino-analyze".to_string(),
                physical_op: "Trino EXPLAIN ANALYZE".to_string(),
                logical_op: "Actual Stage Stats (see Raw Plan Text)".to_string(),
                estimated_cost_pct: 100.0,
                subtree_cost: 0.0,
                estimated_rows: 0.0,
                actual_rows: None,
                actual_elapsed_ms: Some(start.elapsed().as_millis() as f64),
                actual_cpu_ms: None,
                object_name: None,
                children: vec![],
            })
        };
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "Trino {} plan generated in {} ms.",
                    if actual_plan { "actual" } else { "estimated" },
                    elapsed
                ),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: scanned,
            plan_xml: Some(raw),
            plan_tree: tree,
            plan_mode: Some(if actual_plan { "actual" } else { "estimated" }.to_string()),
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let (cols, rows, total, scanned) = run_statement(profile, database, trimmed, max_rows).await?;
    let elapsed = start.elapsed().as_millis() as u64;
    let result_sets = if cols.is_empty() {
        vec![]
    } else {
        vec![ResultSetGrid {
            columns: cols,
            truncated: total > rows.len(),
            total_rows_read: total,
            rows,
        }]
    };
    Ok(QueryResultPayload {
        result_sets,
        messages: vec![QueryMessage {
            level: "info".to_string(),
            text: format!("Trino returned {} row(s) in {} ms.", total, elapsed),
            line: None,
        }],
        execution_ms: elapsed,
        engine_ms: Some(elapsed as i64),
        data_scanned_bytes: scanned,
        plan_xml: None,
        plan_tree: None,
        plan_mode: None,
        missing_indexes: vec![], server_timings: None, dax_plan: None,
    })
}

pub async fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let q = "SELECT query_id, state, \"user\", catalog, schema, query \
             FROM system.runtime.queries \
             WHERE state IN ('RUNNING', 'QUEUED', 'PLANNING') \
             ORDER BY created DESC LIMIT 50";
    let (_, rows, _, _) = run_statement(profile, None, q, 50).await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let get = |i: usize| r.get(i).and_then(|x| x.clone()).unwrap_or_default();
            ActiveSessionItem {
                session_id: get(0),
                status: get(1),
                login_name: get(2),
                database_name: format!("{}.{}", get(3), get(4)),
                command: "QUERY".to_string(),
                wait_type: String::new(),
                blocking_session_id: String::new(),
                cpu_ms: 0,
                elapsed_ms: 0,
                sql_text: get(5),
            }
        })
        .collect())
}

pub async fn kill_session(profile: &ConnectionProfile, query_id: &str) -> Result<String, String> {
    let q = format!(
        "CALL system.runtime.kill_query(query_id => '{}', message => 'Killed from Streamline Studio')",
        escape_lit(query_id.trim())
    );
    let _ = run_statement(profile, None, &q, 1).await?;
    Ok(format!("Killed Trino query {}", query_id.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AuthMode, EngineKind};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[tokio::test]
    async fn mock_trino_statement_polling() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for step in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let body = if step == 0 {
                        format!(
                            r#"{{"id":"q1","nextUri":"http://127.0.0.1:{}/v1/statement/q1/1","stats":{{"state":"RUNNING"}}}}"#,
                            port
                        )
                    } else {
                        r#"{"id":"q1","columns":[{"name":"x","type":"integer"}],"data":[[99]],"stats":{"state":"FINISHED","processedBytes":512}}"#.to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            }
        });

        let profile = ConnectionProfile {
            id: "trino-test".to_string(),
            name: "Trino Mock".to_string(),
            group: String::new(),
            engine: EngineKind::Trino,
            auth_mode: AuthMode::None,
            host: format!("http://127.0.0.1:{}", port),
            port,
            database: "default".to_string(),
            username: "analyst".to_string(),
            password: String::new(),
            access_token: String::new(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: "iceberg".to_string(),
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

        let res = execute_query(&profile, Some("default"), "SELECT 99 AS x", 100, false, false)
            .await
            .unwrap();
        assert_eq!(res.result_sets[0].rows[0][0].as_deref(), Some("99"));
        assert_eq!(res.data_scanned_bytes, Some(512));
    }

    #[tokio::test]
    async fn n03_trino_timeout_reports_rejected_cancellation_accurately() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..305 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.starts_with("DELETE ") {
                    let body = r#"{"error":"forbidden"}"#;
                    format!(
                        "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = format!(
                        r#"{{"id":"q-timeout","nextUri":"http://127.0.0.1:{}/v1/statement/q-timeout/next","stats":{{"state":"RUNNING"}}}}"#,
                        port
                    );
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                if req.starts_with("DELETE ") {
                    break;
                }
            }
        });

        let mut profile = ConnectionProfile::default();
        profile.id = "trino-n03".into();
        profile.engine = EngineKind::Trino;
        profile.auth_mode = AuthMode::None;
        profile.host = format!("http://127.0.0.1:{}", port);
        profile.port = port;
        profile.catalog = "iceberg".into();
        profile.database = "default".into();

        let err = execute_query(&profile, Some("default"), "SELECT 1", 100, false, false)
            .await
            .unwrap_err();
        assert!(err.contains("timed out"), "Expected timeout error: {}", err);
        assert!(
            err.contains("FAILED/rejected") && err.contains("403"),
            "Rejected DELETE must report failed cancellation, not confirmed: {}",
            err
        );
    }
}
