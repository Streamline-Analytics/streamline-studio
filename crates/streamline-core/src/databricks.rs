//! Native Databricks SQL engine powered by the Databricks SQL Statement Execution API 2.0.
//! Supports Personal Access Tokens (PAT), Databricks CLI OAuth, and Azure Entra ID (`az login`),
//! Unity Catalog browsing, DDL scripting, chunked results, and Spark/Photon EXPLAIN plans.

use crate::models::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const AZURE_DATABRICKS_RESOURCE_ID: &str = "2ff814a6-3304-4ab8-85cb-cd0e6f879c1d";

pub(crate) fn normalize_base_url(host: &str) -> Result<String, String> {
    let h = host.trim().trim_end_matches('/');
    if h.is_empty() {
        return Err("Databricks workspace host is empty (e.g. adb-123456.azuredatabricks.net)".into());
    }
    let candidate = if h.starts_with("http://") || h.starts_with("https://") {
        h.to_string()
    } else {
        format!("https://{}", h)
    };
    let parsed = url::Url::parse(&candidate)
        .map_err(|e| format!("Invalid Databricks workspace URL: {}", e))?;
    let is_loopback = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost"));
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback) {
        return Err("Databricks workspace connections require HTTPS.".into());
    }
    Ok(candidate)
}

pub fn extract_warehouse_id(profile: &ConnectionProfile) -> Result<String, String> {
    let wh = profile.warehouse.trim();
    if !wh.is_empty() {
        return Ok(wh.to_string());
    }
    let path = profile.http_path.trim().trim_end_matches('/');
    if let Some(id) = path.rsplit('/').next().filter(|s| !s.is_empty()) {
        return Ok(id.to_string());
    }
    Err("Databricks SQL Warehouse ID or HTTP Path (/sql/1.0/warehouses/<id>) is required.".into())
}

fn fetch_databricks_cli_token(host: &str) -> Result<String, String> {
    let candidates = crate::platform::cli_candidates("databricks");
    let mut last_err = String::new();
    for bin in &candidates {
        match crate::platform::run_cli_output(bin, &["auth", "token", "--host", host]) {
            Ok(out) if out.status.success() => {
                let txt = String::from_utf8_lossy(&out.stdout);
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if let Some(tok) = v.get("access_token").and_then(|t| t.as_str()) {
                        if !tok.is_empty() {
                            return Ok(tok.to_string());
                        }
                    }
                }
                last_err = "Databricks CLI returned no access_token".into();
                break;
            }
            Ok(out) => {
                last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(format!(
        "Failed getting Databricks CLI OAuth token (run `databricks auth login --host {}`): {}",
        host, last_err
    ))
}

fn fetch_azure_databricks_token() -> Result<String, String> {
    let candidates = crate::platform::cli_candidates("az");
    let mut last_err = String::new();
    for bin in &candidates {
        match crate::platform::run_cli_output(
            bin,
            &[
                "account",
                "get-access-token",
                "--resource",
                AZURE_DATABRICKS_RESOURCE_ID,
                "--query",
                "accessToken",
                "-o",
                "tsv",
            ],
        ) {
            Ok(out) if out.status.success() => {
                let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !tok.is_empty() {
                    return Ok(tok);
                }
            }
            Ok(out) => {
                last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(format!(
        "Failed getting Azure Databricks Entra ID token (run `az login`): {}",
        last_err
    ))
}

fn is_trusted_databricks_entra_host(base_url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(base_url)
        .map_err(|e| format!("Invalid Databricks workspace URL: {}", e))?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let ok = host.ends_with(".azuredatabricks.net")
        || host.ends_with(".databricks.com")
        || host.ends_with(".gcp.databricks.com")
        || host.ends_with(".databricks.azure.us")
        || host.ends_with(".databricks.azure.cn");
    if !ok {
        return Err(format!(
            "Refused sending Azure Entra ID token to non-Databricks host '{}'. Expected *.azuredatabricks.net or *.databricks.com.",
            host
        ));
    }
    Ok(())
}

pub(crate) async fn resolve_bearer_token(profile: &ConnectionProfile, base_url: &str) -> Result<String, String> {
    match profile.auth_mode {
        AuthMode::EntraSso => {
            is_trusted_databricks_entra_host(base_url)?;
            crate::entra_sso::get_access_token_for_group(
                &profile.id,
                &profile.group,
                &profile.tenant_id,
                &profile.username,
                crate::entra_sso::SCOPE_DATABRICKS,
                crate::entra_sso::TAG_DATABRICKS,
            )
            .await
        }
        AuthMode::Pat | AuthMode::AccessToken => {
            let tok = profile.access_token.trim();
            if tok.is_empty() {
                Err("Databricks Personal Access Token (PAT) is empty.".into())
            } else {
                Ok(tok.to_string())
            }
        }
        AuthMode::DatabricksCli => {
            let host = base_url.to_string();
            tokio::task::spawn_blocking(move || fetch_databricks_cli_token(&host))
                .await
                .map_err(|e| format!("Databricks CLI task panicked: {}", e))?
        }
        AuthMode::AzureCli => {
            is_trusted_databricks_entra_host(base_url)?;
            tokio::task::spawn_blocking(fetch_azure_databricks_token)
                .await
                .map_err(|e| format!("Azure CLI task panicked: {}", e))?
        }
        _ => {
            let tok = profile.access_token.trim();
            if !tok.is_empty() {
                Ok(tok.to_string())
            } else {
                Err("Select PAT, Databricks CLI OAuth, or Azure CLI auth for Databricks.".into())
            }
        }
    }
}

fn quote_ident(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

fn effective_catalog(profile: &ConnectionProfile) -> Option<String> {
    let c = profile.catalog.trim();
    if c.is_empty() {
        None
    } else {
        Some(c.to_string())
    }
}

async fn run_statement(
    profile: &ConnectionProfile,
    schema_override: Option<&str>,
    sql: &str,
    max_rows: usize,
) -> Result<(Vec<ColumnDef>, Vec<Vec<Option<String>>>, bool, usize, String), String> {
    let base_url = normalize_base_url(&profile.host)?;
    let warehouse_id = extract_warehouse_id(profile)?;
    let token = resolve_bearer_token(profile, &base_url).await?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let mut body = json!({
        "statement": sql,
        "warehouse_id": warehouse_id,
        "wait_timeout": "30s",
        "on_wait_timeout": "CONTINUE",
        "disposition": "INLINE",
        "format": "JSON_ARRAY"
    });
    if let Some(cat) = effective_catalog(profile) {
        body["catalog"] = json!(cat);
    }
    let schema = schema_override
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let s = profile.database.trim();
            if !s.is_empty() {
                Some(s)
            } else {
                let sn = profile.schema_name.trim();
                if !sn.is_empty() { Some(sn) } else { None }
            }
        });
    if let Some(sch) = schema {
        body["schema"] = json!(sch);
    }

    let endpoint = format!("{}/api/2.0/sql/statements", base_url);
    let resp = client
        .post(&endpoint)
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Databricks request failed: {}", e))?;

    let status = resp.status();
    let mut payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid JSON from Databricks (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        let msg = payload
            .get("message")
            .and_then(|v| v.as_str())
            .or_else(|| payload.pointer("/status/error/message").and_then(|v| v.as_str()))
            .unwrap_or("Databricks API error");
        return Err(format!("Databricks HTTP {}: {}", status.as_u16(), msg));
    }

    let stmt_id = payload
        .get("statement_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // Poll until terminal state
    let poll_start = Instant::now();
    loop {
        let state = payload
            .pointer("/status/state")
            .and_then(|v| v.as_str())
            .unwrap_or("SUCCEEDED");
        match state {
            "SUCCEEDED" => break,
            "PENDING" | "RUNNING" => {
                if poll_start.elapsed() > Duration::from_secs(300) {
                    return Err("Databricks statement timed out after 300s.".into());
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
                let poll_url = format!("{}/api/2.0/sql/statements/{}", base_url, stmt_id);
                let pr = client
                    .get(&poll_url)
                    .bearer_auth(&token)
                    .send()
                    .await
                    .map_err(|e| format!("Databricks poll failed: {}", e))?;
                payload = pr
                    .json()
                    .await
                    .map_err(|e| format!("Invalid poll JSON from Databricks: {}", e))?;
            }
            "FAILED" | "CANCELED" | "CLOSED" => {
                let err_msg = payload
                    .pointer("/status/error/message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Query failed");
                return Err(format!("Databricks {}: {}", state, err_msg));
            }
            _ => break,
        }
    }

    let columns: Vec<ColumnDef> = payload
        .pointer("/manifest/schema/columns")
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
                        .get("type_text")
                        .or_else(|| c.get("type_name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("STRING")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    let max_keep = if max_rows == 0 { 100_000 } else { max_rows };
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total_read = 0usize;
    let mut truncated = false;

    fn append_chunk(
        data: &Value,
        rows: &mut Vec<Vec<Option<String>>>,
        total_read: &mut usize,
        truncated: &mut bool,
        max_keep: usize,
    ) {
        if let Some(arr) = data.get("data_array").and_then(|v| v.as_array()) {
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

    if let Some(res_obj) = payload.get("result") {
        append_chunk(res_obj, &mut rows, &mut total_read, &mut truncated, max_keep);
        let mut next_chunk = res_obj.get("next_chunk_index").and_then(|v| v.as_u64());
        while let Some(chunk_idx) = next_chunk {
            if rows.len() >= max_keep {
                truncated = true;
                break;
            }
            let chunk_url = format!(
                "{}/api/2.0/sql/statements/{}/result/chunks/{}",
                base_url, stmt_id, chunk_idx
            );
            let cr = client
                .get(&chunk_url)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| format!("Databricks chunk {} fetch failed: {}", chunk_idx, e))?;
            let chunk_val: Value = cr
                .json()
                .await
                .map_err(|e| format!("Invalid chunk JSON: {}", e))?;
            append_chunk(&chunk_val, &mut rows, &mut total_read, &mut truncated, max_keep);
            next_chunk = chunk_val.get("next_chunk_index").and_then(|v| v.as_u64());
        }
    }

    let manifest_total = payload
        .pointer("/manifest/total_row_count")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(total_read);
    let final_total = total_read.max(manifest_total);
    if final_total > rows.len() {
        truncated = true;
    }

    Ok((columns, rows, truncated, final_total, stmt_id))
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let (_, rows, _, _, _) = run_statement(
        profile,
        None,
        "SELECT current_catalog() AS cat, current_schema() AS sch",
        10,
    )
    .await?;
    let cat = rows
        .first()
        .and_then(|r| r.first())
        .and_then(|c| c.as_deref())
        .unwrap_or("main");
    let sch = rows
        .first()
        .and_then(|r| r.get(1))
        .and_then(|c| c.as_deref())
        .unwrap_or("default");
    Ok(format!("Connected to Databricks SQL ({}.{})", cat, sch))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let sql = if let Some(cat) = effective_catalog(profile) {
        format!("SHOW SCHEMAS IN {}", quote_ident(&cat))
    } else {
        "SHOW SCHEMAS".to_string()
    };
    let (_, rows, _, _, _) = run_statement(profile, None, &sql, 2000).await?;
    let mut schemas: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .filter(|s| !s.eq_ignore_ascii_case("information_schema"))
        .collect();
    schemas.sort();
    Ok(schemas)
}

pub async fn list_objects(profile: &ConnectionProfile, database: &str) -> Result<Vec<ObjectItem>, String> {
    // Prefer Unity Catalog information_schema for tables & views; fallback to SHOW TABLES
    let cat_prefix = effective_catalog(profile)
        .map(|c| format!("{}.", quote_ident(&c)))
        .unwrap_or_default();
    let esc_db = database.replace('\'', "''");
    let info_sql = format!(
        "SELECT table_schema, table_name, table_type \
         FROM {}information_schema.tables \
         WHERE table_schema = '{}' \
         ORDER BY table_type, table_name",
        cat_prefix, esc_db
    );

    let mut items: Vec<ObjectItem> = Vec::new();
    match run_statement(profile, Some(database), &info_sql, 5000).await {
        Ok((_, rows, _, _, _)) => {
            for r in rows {
                let sch = r.first().and_then(|c| c.clone()).unwrap_or_else(|| database.to_string());
                let name = match r.get(1).and_then(|c| c.clone()) {
                    Some(n) => n,
                    None => continue,
                };
                let raw_type = r
                    .get(2)
                    .and_then(|c| c.as_deref())
                    .unwrap_or("TABLE")
                    .to_ascii_uppercase();
                let kind = if raw_type.contains("VIEW") {
                    "VIEW"
                } else {
                    "TABLE"
                };
                items.push(ObjectItem {
                    schema: sch,
                    name,
                    kind: kind.to_string(),
                });
            }
        }
        Err(_) => {
            let show_sql = format!("SHOW TABLES IN {}", quote_ident(database));
            let (_, rows, _, _, _) = run_statement(profile, Some(database), &show_sql, 5000).await?;
            for r in rows {
                // SHOW TABLES returns (database, tableName, isTemporary)
                if let Some(name) = r.get(1).and_then(|c| c.clone()).or_else(|| r.first().and_then(|c| c.clone())) {
                    items.push(ObjectItem {
                        schema: database.to_string(),
                        name,
                        kind: "TABLE".to_string(),
                    });
                }
            }
        }
    }

    // Also try listing Unity Catalog functions (best effort)
    let fn_sql = format!(
        "SELECT routine_schema, routine_name FROM {}information_schema.routines WHERE routine_schema = '{}' ORDER BY routine_name",
        cat_prefix, esc_db
    );
    if let Ok((_, rows, _, _, _)) = run_statement(profile, Some(database), &fn_sql, 1000).await {
        for r in rows {
            if let Some(name) = r.get(1).and_then(|c| c.clone()) {
                let sch = r.first().and_then(|c| c.clone()).unwrap_or_else(|| database.to_string());
                items.push(ObjectItem {
                    schema: sch,
                    name,
                    kind: "FUNCTION".to_string(),
                });
            }
        }
    }

    items.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.name.cmp(&b.name)));
    Ok(items)
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let fqn = match effective_catalog(profile) {
        Some(c) => format!("{}.{}.{}", quote_ident(&c), quote_ident(database), quote_ident(table)),
        None => format!("{}.{}", quote_ident(database), quote_ident(table)),
    };
    let (_, rows, _, _, _) = run_statement(profile, Some(database), &format!("DESCRIBE TABLE {}", fqn), 1000).await?;
    let mut cols = Vec::new();
    for r in rows {
        let name = match r.first().and_then(|c| c.as_deref()) {
            Some(s) if !s.trim().is_empty() && !s.starts_with('#') => s.trim().to_string(),
            _ => break, // Databricks DESCRIBE prints `# Partition Information` separator
        };
        let dt = r
            .get(1)
            .and_then(|c| c.clone())
            .unwrap_or_else(|| "string".to_string());
        cols.push(ColumnItem {
            name,
            data_type: dt,
            nullable: true,
            is_primary_key: false,
        });
    }
    Ok(cols)
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let fqn = match effective_catalog(profile) {
        Some(c) => format!("{}.{}.{}", quote_ident(&c), quote_ident(database), quote_ident(name)),
        None => format!("{}.{}", quote_ident(database), quote_ident(name)),
    };
    let sql = if kind == "FUNCTION" {
        format!("DESCRIBE FUNCTION EXTENDED {}", fqn)
    } else {
        format!("SHOW CREATE TABLE {}", fqn)
    };
    let (_, rows, _, _, _) = run_statement(profile, Some(database), &sql, 500).await?;
    let lines: Vec<String> = rows
        .into_iter()
        .filter_map(|r| r.into_iter().next().flatten())
        .collect();
    if lines.is_empty() {
        Ok(format!("-- Could not retrieve DDL for {}", fqn))
    } else {
        Ok(lines.join("\n"))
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
    let t0 = Instant::now();
    let want_plan = estimated_plan || actual_plan;
    let effective_sql = if want_plan {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.to_ascii_uppercase().starts_with("EXPLAIN") {
            trimmed.to_string()
        } else if actual_plan {
            format!("EXPLAIN COST {}", trimmed)
        } else {
            format!("EXPLAIN FORMATTED {}", trimmed)
        }
    } else {
        sql.to_string()
    };

    let fetch_cap = if want_plan { 100_000 } else { max_rows };
    let (columns, rows, truncated, total_read, stmt_id) =
        run_statement(profile, database, &effective_sql, fetch_cap).await?;
    let elapsed = t0.elapsed().as_millis() as u64;

    if want_plan {
        let raw_plan: String = rows
            .iter()
            .filter_map(|r| r.first().and_then(|c| c.as_deref()))
            .collect::<Vec<_>>()
            .join("\n");
        let plan_tree = parse_spark_explain_formatted(&raw_plan);
        let messages = vec![
            QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "Databricks {} [{}]{}",
                    if actual_plan { "EXPLAIN COST" } else { "EXPLAIN FORMATTED" },
                    stmt_id,
                    if actual_plan {
                        " (estimated cost & table statistics — Spark SQL EXPLAIN does not execute or return runtime row counts)"
                    } else {
                        ""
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
        return Ok(QueryResultPayload {
            result_sets: Vec::new(),
            messages,
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: if raw_plan.trim().is_empty() {
                None
            } else {
                Some(raw_plan)
            },
            plan_tree,
            plan_mode: Some(if actual_plan { "cost_estimated" } else { "estimated" }.to_string()),
            missing_indexes: Vec::new(), server_timings: None, dax_plan: None,
        });
    }

    let messages = vec![
        QueryMessage {
            level: "info".to_string(),
            text: format!(
                "Databricks Statement {}: {} rows returned{}",
                stmt_id,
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
        plan_xml: None,
        plan_tree: None,
        plan_mode: None,
        missing_indexes: Vec::new(), server_timings: None, dax_plan: None,
    })
}

/// Parse Spark / Photon `EXPLAIN FORMATTED` indented tree into `PlanOperator` cards.
pub fn parse_spark_explain_formatted(raw: &str) -> Option<PlanOperator> {
    let mut tree_lines: Vec<(usize, String)> = Vec::new();
    let mut in_plan = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("== Physical Plan ==") {
            in_plan = true;
            continue;
        }
        if in_plan && trimmed.is_empty() && !tree_lines.is_empty() {
            break;
        }
        if !in_plan && (trimmed.starts_with('*') || trimmed.starts_with("+-") || trimmed.starts_with("AdaptiveSparkPlan")) {
            in_plan = true;
        }
        if !in_plan || trimmed.is_empty() {
            continue;
        }
        // Depth is determined by the column of the first operator character after tree prefixes (`|`, `:`, `+`, `-`, ` `, `*`)
        let prefix_len = line
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'|' | b':' | b'+' | b'-'))
            .count();
        let label = line[prefix_len..].trim().trim_start_matches('*').trim();
        if label.is_empty() {
            continue;
        }
        tree_lines.push((prefix_len, label.to_string()));
    }

    if tree_lines.is_empty() {
        return None;
    }

    fn build_subtree(lines: &[(usize, String)], idx: &mut usize, parent_depth: isize) -> Option<PlanOperator> {
        let (depth, ref label) = *lines.get(*idx)?;
        if (depth as isize) <= parent_depth {
            return None;
        }
        let my_idx = *idx;
        *idx += 1;

        // Clean trailing `(1)` node ID suffix
        let clean = label.split(" (").next().unwrap_or(label).trim();
        let mut parts = clean.splitn(2, ' ');
        let physical_op = parts.next().unwrap_or(clean).to_string();
        let detail = parts.next().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

        let (logical_op, object_name) = if physical_op.contains("Scan") {
            let obj = detail
                .as_deref()
                .and_then(|d| d.split_whitespace().last())
                .map(|s| s.to_string());
            (physical_op.clone(), obj)
        } else {
            (detail.unwrap_or_else(|| physical_op.clone()), None)
        };

        let mut children = Vec::new();
        while *idx < lines.len() && (lines[*idx].0 as isize) > (depth as isize) {
            if let Some(ch) = build_subtree(lines, idx, depth as isize) {
                children.push(ch);
            } else {
                break;
            }
        }

        Some(PlanOperator {
            id: my_idx.to_string(),
            physical_op,
            logical_op,
            estimated_cost_pct: 0.0,
            subtree_cost: 0.0,
            estimated_rows: 0.0,
            actual_rows: None,
            actual_elapsed_ms: None,
            actual_cpu_ms: None,
            object_name,
            children,
        })
    }

    let mut idx = 0;
    build_subtree(&tree_lines, &mut idx, -1)
}

/// Live Activity Monitor for Databricks SQL Warehouses (`/api/2.0/sql/history/queries`).
pub async fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let base_url = normalize_base_url(&profile.host)?;
    let token = resolve_bearer_token(profile, &base_url).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let mut url = format!("{}/api/2.0/sql/history/queries?max_results=50", base_url);
    if let Ok(wh) = extract_warehouse_id(profile) {
        url.push_str(&format!("&filter_by.warehouse_ids={}", wh));
    }

    let resp = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Databricks Query History request failed: {}", e))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Databricks history JSON (HTTP {}): {}", status, e))?;
    if !status.is_success() {
        let msg = val
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Databricks history API error");
        return Err(format!("Databricks HTTP {}: {}", status.as_u16(), msg));
    }

    let mut items = Vec::new();
    if let Some(arr) = val.get("res").and_then(|v| v.as_array()) {
        for q in arr {
            let s = |k: &str| {
                q.get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            };
            let dur = q.get("duration").and_then(|v| v.as_i64()).unwrap_or(0);
            let rows_prod = q.get("rows_produced").and_then(|v| v.as_i64()).unwrap_or(0);
            items.push(ActiveSessionItem {
                session_id: s("query_id"),
                status: s("status"),
                login_name: s("user_name"),
                database_name: s("warehouse_id"),
                command: s("statement_type"),
                wait_type: if rows_prod > 0 {
                    format!("{} rows", rows_prod)
                } else {
                    String::new()
                },
                blocking_session_id: String::new(),
                cpu_ms: dur,
                elapsed_ms: dur,
                sql_text: s("query_text"),
            });
        }
    }
    Ok(items)
}

/// Cancel a running Databricks SQL statement (`POST /api/2.0/sql/statements/{id}/cancel`).
pub async fn kill_session(profile: &ConnectionProfile, statement_id: &str) -> Result<String, String> {
    let sid = statement_id.trim();
    if sid.is_empty()
        || sid.len() > 128
        || !sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("Invalid Databricks Statement ID.".into());
    }
    let base_url = normalize_base_url(&profile.host)?;
    let token = resolve_bearer_token(profile, &base_url).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let url = format!("{}/api/2.0/sql/statements/{}/cancel", base_url, sid);
    let resp = client
        .post(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Databricks cancel request failed: {}", e))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("Databricks cancel HTTP {}: {}", status.as_u16(), body));
    }
    Ok(format!("Cancelled Databricks statement {}", sid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_spark_photon_explain_formatted_tree() {
        let plan = "\
== Physical Plan ==
AdaptiveSparkPlan (5)
+- == Current Plan ==
   +- PhotonProject (4)
      +- PhotonBroadcastHashJoin (3)
         :- PhotonScan parquet main.silver.orders (1)
         +- BroadcastExchange (2)
            +- PhotonScan parquet main.silver.customers (0)

(1) PhotonScan parquet main.silver.orders
Output [2]: [id#1, total#2]";

        let tree = parse_spark_explain_formatted(plan).expect("should parse Spark plan");
        assert_eq!(tree.physical_op, "AdaptiveSparkPlan");
        let serialized = serde_json::to_string(&tree).unwrap();
        assert!(serialized.contains("main.silver.orders"));
        assert!(serialized.contains("main.silver.customers"));
        assert!(serialized.contains("PhotonBroadcastHashJoin"));
    }

    #[tokio::test]
    async fn mock_databricks_statement_api_polling_and_chunks() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for step in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = match step {
                    0 => json!({
                        "statement_id": "stmt-dbx-1",
                        "status": { "state": "PENDING" }
                    }),
                    1 => json!({
                        "statement_id": "stmt-dbx-1",
                        "status": { "state": "SUCCEEDED" },
                        "manifest": {
                            "total_row_count": 2,
                            "schema": {
                                "columns": [
                                    { "name": "id", "type_text": "BIGINT" },
                                    { "name": "name", "type_text": "STRING" }
                                ]
                            }
                        },
                        "result": {
                            "data_array": [["1", "AcmeCorp"]],
                            "next_chunk_index": 1
                        }
                    }),
                    _ => json!({
                        "data_array": [["2", "Streamline"]]
                    }),
                }
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let profile = ConnectionProfile {
            id: "dbx-mock".into(),
            name: "Mock Databricks".into(),
            group: String::new(),
            engine: EngineKind::Databricks,
            auth_mode: AuthMode::Pat,
            host: format!("http://{}", addr),
            port: 443,
            database: "silver".into(),
            username: String::new(),
            password: String::new(),
            access_token: "dapi-test-token".into(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: "main".into(),
            workgroup: String::new(),
            s3_output_location: String::new(),
            result_fetcher: String::new(),
            account: String::new(),
            warehouse: String::new(),
            role: String::new(),
            schema_name: String::new(),
            http_path: "/sql/1.0/warehouses/wh12345".into(),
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

        assert_eq!(extract_warehouse_id(&profile).unwrap(), "wh12345");
        let res = execute_query(&profile, Some("silver"), "SELECT id, name FROM orders", 100, false, false)
            .await
            .expect("mock databricks query should succeed");
        assert_eq!(res.result_sets.len(), 1);
        assert_eq!(res.result_sets[0].rows.len(), 2);
        assert_eq!(res.result_sets[0].rows[0][1].as_deref(), Some("AcmeCorp"));
        assert_eq!(res.result_sets[0].rows[1][1].as_deref(), Some("Streamline"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn mock_databricks_activity_monitor_and_cancel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for step in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = if step == 0 {
                    json!({
                        "res": [{
                            "query_id": "stmt-999",
                            "status": "RUNNING",
                            "user_name": "analyst@example.com",
                            "warehouse_id": "wh12345",
                            "statement_type": "SELECT",
                            "duration": 1240,
                            "rows_produced": 500,
                            "query_text": "SELECT * FROM main.silver.orders"
                        }]
                    })
                    .to_string()
                } else {
                    "{}".to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let profile = ConnectionProfile {
            id: "dbx-act".into(),
            name: "Mock DBX".into(),
            group: String::new(),
            engine: EngineKind::Databricks,
            auth_mode: AuthMode::Pat,
            host: format!("http://{}", addr),
            port: 443,
            database: "silver".into(),
            username: String::new(),
            password: String::new(),
            access_token: "dapi-mock".into(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: "main".into(),
            workgroup: String::new(),
            s3_output_location: String::new(),
            result_fetcher: String::new(),
            account: String::new(),
            warehouse: "wh12345".into(),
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
            ssl_mode: String::new(),
            ssh_enabled: false,
            ssh_host: String::new(),
            ssh_port: 22,
            ssh_user: String::new(),
            ssh_password: String::new(),
            ssh_key_path: String::new(),
            ssh_passphrase: String::new(),
        };

        let items = list_activity(&profile).await.expect("list_activity should succeed");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].session_id, "stmt-999");
        assert_eq!(items[0].status, "RUNNING");

        let msg = kill_session(&profile, "stmt-999").await.expect("cancel should succeed");
        assert!(msg.contains("stmt-999"));
        server.await.unwrap();
    }
}
