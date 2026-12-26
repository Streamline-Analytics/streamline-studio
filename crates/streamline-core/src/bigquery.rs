//! Pure-Rust Google BigQuery REST API v2 engine.
//! Supports Google OAuth2 Browser SSO (PKCE), Service Account JSON (RS256 JWT),
//! `gcloud` CLI ADC, and raw OAuth Bearer tokens.
//! Provides zero-cost `dryRun` Estimated Plans (with exact bytes scanned), Actual Stage Plans,
//! Dataset/Table/View/Column Object Explorer, View DDL, and live Running Jobs Activity Monitor.

use crate::google_sso;
use crate::models::{
    ActiveSessionItem, AuthMode, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem,
    PlanOperator, QueryMessage, QueryResultPayload, ResultSetGrid,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const DEFAULT_BQ_API: &str = "https://bigquery.googleapis.com/bigquery/v2";

fn api_base(profile: &ConnectionProfile) -> Result<String, String> {
    let custom = profile.host.trim().trim_end_matches('/');
    if custom.is_empty() {
        return Ok(DEFAULT_BQ_API.to_string());
    }
    if custom.starts_with("https://")
        || custom.starts_with("http://127.0.0.1")
        || custom.starts_with("http://localhost")
    {
        Ok(custom.to_string())
    } else {
        Err("BigQuery endpoint override must use https:// (or localhost for testing).".to_string())
    }
}

fn project_id(profile: &ConnectionProfile) -> Result<&str, String> {
    let p = profile.project_id.trim();
    if p.is_empty() {
        Err("BigQuery Project ID is required.".to_string())
    } else {
        Ok(p)
    }
}

pub(crate) async fn resolve_token(profile: &ConnectionProfile) -> Result<String, String> {
    match profile.auth_mode {
        AuthMode::ServiceAccount => {
            if profile.service_account_json.trim().is_empty() {
                return Err("Paste a Google Cloud Service Account JSON key.".to_string());
            }
            google_sso::get_service_account_token(&profile.id, &profile.service_account_json).await
        }
        AuthMode::GoogleSso => {
            google_sso::get_google_sso_token(
                &profile.id,
                &profile.google_client_id,
                &profile.google_client_secret,
            )
            .await
        }
        AuthMode::GcloudCli => tokio::task::spawn_blocking(google_sso::fetch_gcloud_cli_token)
            .await
            .map_err(|e| format!("gcloud CLI task failed: {}", e))?,
        AuthMode::AccessToken | AuthMode::Pat => {
            let tok = profile.access_token.trim();
            if tok.is_empty() {
                Err("BigQuery Bearer access token is required.".to_string())
            } else {
                Ok(tok.to_string())
            }
        }
        _ => {
            if !profile.service_account_json.trim().is_empty() {
                google_sso::get_service_account_token(&profile.id, &profile.service_account_json)
                    .await
            } else if !profile.access_token.trim().is_empty() {
                Ok(profile.access_token.trim().to_string())
            } else {
                tokio::task::spawn_blocking(google_sso::fetch_gcloud_cli_token)
                    .await
                    .map_err(|e| format!("gcloud CLI task failed: {}", e))?
            }
        }
    }
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))
}

fn extract_bq_error(status: reqwest::StatusCode, body: &Value) -> String {
    if let Some(msg) = body.pointer("/error/message").and_then(|v| v.as_str()) {
        return format!("BigQuery error ({}): {}", status, msg);
    }
    format!("BigQuery error ({}): {}", status, body)
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let url = format!("{}/projects/{}/datasets?maxResults=5", base, proj);
    let resp = http_client()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery connection failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &body));
    }
    let count = body
        .get("datasets")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    Ok(format!("Connected to BigQuery project '{}' ({} dataset(s) visible)", proj, count))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let url = format!("{}/projects/{}/datasets?maxResults=500", base, proj);
    let resp = http_client()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery list datasets failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &body));
    }
    let mut out: Vec<String> = body
        .get("datasets")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|d| d.pointer("/datasetReference/datasetId").and_then(|v| v.as_str()))
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    Ok(out)
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    dataset: &str,
) -> Result<Vec<ObjectItem>, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let url = format!(
        "{}/projects/{}/datasets/{}/tables?maxResults=1000",
        base, proj, dataset
    );
    let resp = http_client()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery list tables failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &body));
    }
    let mut out: Vec<ObjectItem> = body
        .get("tables")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let name = t.pointer("/tableReference/tableId").and_then(|v| v.as_str())?;
                    let bq_type = t.get("type").and_then(|v| v.as_str()).unwrap_or("TABLE");
                    let kind = if bq_type.contains("VIEW") { "VIEW" } else { "TABLE" };
                    Some(ObjectItem {
                        schema: dataset.to_string(),
                        name: name.to_string(),
                        kind: kind.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    dataset: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let url = format!("{}/projects/{}/datasets/{}/tables/{}", base, proj, dataset, table);
    let resp = http_client()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery table metadata failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &body));
    }
    let cols = body
        .pointer("/schema/fields")
        .and_then(|v| v.as_array())
        .map(|fields| {
            fields
                .iter()
                .filter_map(|f| {
                    let name = f.get("name").and_then(|v| v.as_str())?.to_string();
                    let raw_type = f.get("type").and_then(|v| v.as_str()).unwrap_or("STRING");
                    let mode = f.get("mode").and_then(|v| v.as_str()).unwrap_or("NULLABLE");
                    let data_type = if mode == "REPEATED" {
                        format!("ARRAY<{}>", raw_type)
                    } else {
                        raw_type.to_string()
                    };
                    Some(ColumnItem {
                        name,
                        data_type,
                        nullable: mode != "REQUIRED",
                        is_primary_key: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(cols)
}

pub async fn script_object(
    profile: &ConnectionProfile,
    dataset: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let url = format!("{}/projects/{}/datasets/{}/tables/{}", base, proj, dataset, name);
    let resp = http_client()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery script_object failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &body));
    }
    if kind.eq_ignore_ascii_case("VIEW") {
        if let Some(q) = body
            .pointer("/view/query")
            .or_else(|| body.pointer("/materializedView/query"))
            .and_then(|v| v.as_str())
        {
            return Ok(format!(
                "CREATE OR REPLACE VIEW `{}.{}.{}` AS\n{};",
                proj,
                dataset,
                name,
                q.trim_end_matches(';')
            ));
        }
    }
    let cols = list_columns(profile, dataset, name).await?;
    let lines: Vec<String> = cols
        .iter()
        .map(|c| {
            format!(
                "  `{}` {}{}",
                c.name,
                c.data_type,
                if c.nullable { "" } else { " NOT NULL" }
            )
        })
        .collect();
    Ok(format!(
        "CREATE TABLE `{}.{}.{}` (\n{}\n);",
        proj,
        dataset,
        name,
        lines.join(",\n")
    ))
}

pub fn parse_bq_query_plan(stages: &[Value]) -> Option<PlanOperator> {
    if stages.is_empty() {
        return None;
    }
    let total_ms: f64 = stages
        .iter()
        .filter_map(|s| {
            s.get("computeMsAvg")
                .or_else(|| s.get("waitMsAvg"))
                .and_then(|v| v.as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| v.as_f64()))
        })
        .sum::<f64>()
        .max(1.0);

    let mut nodes: Vec<PlanOperator> = stages
        .iter()
        .enumerate()
        .map(|(idx, s)| {
            let id = s
                .get("id")
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| idx.to_string());
            let name = s
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Stage")
                .to_string();
            let compute_ms = s
                .get("computeMsAvg")
                .and_then(|v| v.as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| v.as_f64()))
                .unwrap_or(0.0);
            let records_read = s
                .get("recordsRead")
                .and_then(|v| v.as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| v.as_f64()))
                .unwrap_or(0.0);
            let records_written = s
                .get("recordsWritten")
                .and_then(|v| v.as_str().and_then(|x| x.parse::<f64>().ok()).or_else(|| v.as_f64()));
            let pct = ((compute_ms / total_ms) * 100.0).clamp(0.0, 100.0);
            let step_summary = s
                .get("steps")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|st| st.get("kind").and_then(|k| k.as_str()))
                .map(String::from);

            PlanOperator {
                id: format!("bq-{}", id),
                physical_op: name,
                logical_op: step_summary.unwrap_or_else(|| "BigQuery Stage".to_string()),
                estimated_cost_pct: pct,
                subtree_cost: compute_ms,
                estimated_rows: records_read,
                actual_rows: records_written,
                actual_elapsed_ms: Some(compute_ms),
                actual_cpu_ms: None,
                object_name: None,
                children: vec![],
            }
        })
        .collect();

    // Chain stages root-first (BigQuery lists output stage last)
    let mut root = nodes.pop()?;
    root.children = nodes;
    Some(root)
}

fn format_bq_cell(val: &Value) -> Option<String> {
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    Some(val.to_string())
}

/// Validate every BigQuery `getQueryResults` response page (first page AND subsequent pages — N05).
fn validate_bq_results_page(status: reqwest::StatusCode, body: &Value) -> Result<(), String> {
    if !status.is_success() {
        return Err(extract_bq_error(status, body));
    }
    if let Some(errs) = body.get("errors").and_then(|v| v.as_array()) {
        if let Some(first_msg) = errs
            .first()
            .and_then(|e| e.get("message").or_else(|| e.get("reason")))
            .and_then(|v| v.as_str())
        {
            return Err(format!("BigQuery query error: {}", first_msg));
        }
        if !errs.is_empty() {
            return Err(format!("BigQuery query returned {} error(s).", errs.len()));
        }
    }
    if let Some(msg) = body
        .pointer("/status/errorResult/message")
        .and_then(|v| v.as_str())
    {
        return Err(format!("BigQuery job error: {}", msg));
    }
    if let Some(complete) = body.get("jobComplete").and_then(|v| v.as_bool()) {
        if !complete {
            return Err("BigQuery returned an incomplete results page (jobComplete=false).".to_string());
        }
    }
    Ok(())
}

async fn cancel_bq_job_best_effort(
    client: &reqwest::Client,
    base: &str,
    proj: &str,
    job_id: &str,
    job_loc: Option<&str>,
    token: &str,
) -> String {
    let mut url = format!("{}/projects/{}/jobs/{}/cancel", base, proj, job_id);
    if let Some(loc) = job_loc.filter(|s| !s.trim().is_empty()) {
        url.push_str(&format!("?location={}", loc.trim()));
    }
    match client.post(&url).bearer_auth(token).send().await {
        Ok(resp) if resp.status().is_success() => {
            format!("cancellation confirmed (HTTP {})", resp.status().as_u16())
        }
        Ok(resp) => {
            format!(
                "cancellation FAILED/rejected (HTTP {}) — job '{}' may still be running",
                resp.status().as_u16(),
                job_id
            )
        }
        Err(e) => format!("cancellation status UNKNOWN ({})", e),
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
    execute_query_with_poll_limits(profile, database, sql, max_rows, estimated_plan, actual_plan, 120, 400).await
}

async fn execute_query_with_poll_limits(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
    max_polls: usize,
    poll_sleep_ms: u64,
) -> Result<QueryResultPayload, String> {
    let start = Instant::now();
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let client = http_client()?;

    let default_dataset = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = profile.database.trim();
            if d.is_empty() { None } else { Some(d) }
        });

    let mut query_cfg = json!({
        "query": sql,
        "useLegacySql": false,
        "dryRun": estimated_plan,
    });
    if let Some(ds) = default_dataset {
        query_cfg["defaultDataset"] = json!({
            "projectId": proj,
            "datasetId": ds
        });
    }

    let mut job_body = json!({
        "configuration": {
            "query": query_cfg,
            "dryRun": estimated_plan,
        }
    });
    if !profile.location.trim().is_empty() {
        job_body["jobReference"] = json!({ "location": profile.location.trim() });
    }

    let submit_url = format!("{}/projects/{}/jobs", base, proj);
    let resp = client
        .post(&submit_url)
        .bearer_auth(&token)
        .json(&job_body)
        .send()
        .await
        .map_err(|e| format!("BigQuery job submit failed: {}", e))?;
    let status = resp.status();
    let job: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &job));
    }

    if let Some(err_msg) = job.pointer("/status/errorResult/message").and_then(|v| v.as_str()) {
        return Err(format!("BigQuery query error: {}", err_msg));
    }

    let bytes_processed = job
        .pointer("/statistics/totalBytesProcessed")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| v.as_i64()));

    if estimated_plan {
        let elapsed = start.elapsed().as_millis() as u64;
        let mb = bytes_processed.unwrap_or(0) as f64 / (1024.0 * 1024.0);
        let stmt_type = job
            .pointer("/statistics/query/statementType")
            .and_then(|v| v.as_str())
            .unwrap_or("QUERY");
        let plan_tree = PlanOperator {
            id: "bq-dryrun".to_string(),
            physical_op: format!("BigQuery Dry-Run ({})", stmt_type),
            logical_op: format!("Estimated Scan: {:.2} MB (0 bytes billed)", mb),
            estimated_cost_pct: 100.0,
            subtree_cost: mb,
            estimated_rows: 0.0,
            actual_rows: None,
            actual_elapsed_ms: None,
            actual_cpu_ms: None,
            object_name: default_dataset.map(String::from),
            children: vec![],
        };
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "BigQuery dry-run succeeded in {} ms (estimated scan: {:.2} MB, $0 billed).",
                    elapsed, mb
                ),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: bytes_processed,
            plan_xml: Some(serde_json::to_string_pretty(&job).unwrap_or_default()),
            plan_tree: Some(plan_tree),
            plan_mode: Some("estimated".to_string()),
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let job_id = job
        .pointer("/jobReference/jobId")
        .and_then(|v| v.as_str())
        .ok_or("BigQuery job response missing jobId")?
        .to_string();
    let job_loc = job
        .pointer("/jobReference/location")
        .and_then(|v| v.as_str())
        .map(String::from);

    // Poll getQueryResults until jobComplete == true
    let mut results_body = Value::Null;
    for _ in 0..max_polls {
        let mut url = format!(
            "{}/projects/{}/queries/{}?maxResults={}&timeoutMs=5000",
            base,
            proj,
            job_id,
            max_rows.min(100_000)
        );
        if let Some(ref loc) = job_loc {
            url.push_str(&format!("&location={}", loc));
        }
        let r = client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("BigQuery poll failed: {}", e))?;
        let st = r.status();
        let b: Value = r.json().await.map_err(|e| e.to_string())?;
        if !st.is_success() {
            return Err(extract_bq_error(st, &b));
        }
        if b.get("jobComplete").and_then(|v| v.as_bool()).unwrap_or(false) {
            validate_bq_results_page(st, &b)?;
            results_body = b;
            break;
        }
        if poll_sleep_ms > 0 {
            tokio::time::sleep(Duration::from_millis(poll_sleep_ms)).await;
        }
    }

    if results_body.is_null() {
        // N05: Attempt cancellation of the timed-out job using known job_id & location
        let cancel_status = cancel_bq_job_best_effort(
            &client,
            &base,
            proj,
            &job_id,
            job_loc.as_deref(),
            &token,
        )
        .await;
        return Err(format!(
            "BigQuery query job '{}' timed out while waiting for completion ({}).",
            job_id, cancel_status
        ));
    }

    let cols: Vec<ColumnDef> = results_body
        .pointer("/schema/fields")
        .and_then(|v| v.as_array())
        .map(|fields| {
            fields
                .iter()
                .map(|f| ColumnDef {
                    name: f.get("name").and_then(|v| v.as_str()).unwrap_or("col").to_string(),
                    data_type: f.get("type").and_then(|v| v.as_str()).unwrap_or("STRING").to_string(),
                })
                .collect()
        })
        .unwrap_or_default();

    const MAX_RESULT_BYTES: usize = 32 * 1024 * 1024;
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total_bytes_buffered: usize = 0;
    let mut page_body = results_body.clone();
    let mut hit_byte_cap = false;
    let mut hit_page_cap = false;
    for page_idx in 0..=50 {
        if let Some(raw_rows) = page_body.get("rows").and_then(|v| v.as_array()) {
            for r in raw_rows {
                if rows.len() >= max_rows {
                    break;
                }
                if let Some(cells) = r.get("f").and_then(|v| v.as_array()) {
                    let row_vals: Vec<Option<String>> = cells
                        .iter()
                        .map(|c| c.get("v").and_then(format_bq_cell))
                        .collect();
                    let row_bytes: usize = row_vals
                        .iter()
                        .map(|v| v.as_ref().map_or(0, |s| s.len()))
                        .sum();
                    if total_bytes_buffered.saturating_add(row_bytes) > MAX_RESULT_BYTES {
                        hit_byte_cap = true;
                        break;
                    }
                    total_bytes_buffered = total_bytes_buffered.saturating_add(row_bytes);
                    rows.push(row_vals);
                }
            }
        }
        if rows.len() >= max_rows || hit_byte_cap {
            break;
        }
        let Some(next_token) = page_body
            .get("pageToken")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
        else {
            break;
        };
        if page_idx == 50 {
            hit_page_cap = true;
            break;
        }
        let remaining = max_rows.saturating_sub(rows.len()).clamp(1, 100_000);
        let mut page_url = url::Url::parse(&format!(
            "{}/projects/{}/queries/{}",
            base, proj, job_id
        ))
        .map_err(|e| format!("Invalid BigQuery page URL: {}", e))?;
        {
            let mut qp = page_url.query_pairs_mut();
            qp.append_pair("maxResults", &remaining.to_string());
            qp.append_pair("pageToken", &next_token);
            if let Some(ref loc) = job_loc {
                qp.append_pair("location", loc);
            }
        }
        let pr = client
            .get(page_url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("BigQuery page fetch failed: {}", e))?;
        let pst = pr.status();
        let pb: Value = pr.json().await.map_err(|e| e.to_string())?;
        // N05: Validate EVERY subsequent page for HTTP errors, `errors[]`, `errorResult`, and `jobComplete`
        validate_bq_results_page(pst, &pb)?;
        page_body = pb;
    }

    let total_rows = results_body
        .get("totalRows")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<usize>().ok()))
        .unwrap_or(rows.len());
    let final_bytes = results_body
        .get("totalBytesProcessed")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        .or(bytes_processed);

    let mut plan_tree = None;
    let mut plan_xml = None;
    let mut plan_mode = None;
    if actual_plan {
        let mut job_url = format!("{}/projects/{}/jobs/{}", base, proj, job_id);
        if let Some(ref loc) = job_loc {
            job_url.push_str(&format!("?location={}", loc));
        }
        if let Ok(jr) = client.get(&job_url).bearer_auth(&token).send().await {
            if let Ok(jb) = jr.json::<Value>().await {
                if let Some(stages) = jb.pointer("/statistics/query/queryPlan").and_then(|v| v.as_array()) {
                    plan_tree = parse_bq_query_plan(stages);
                    plan_xml = Some(serde_json::to_string_pretty(stages).unwrap_or_default());
                    plan_mode = Some("actual".to_string());
                }
            }
        }
    }

    let elapsed = start.elapsed().as_millis() as u64;
    let result_sets = if cols.is_empty() {
        vec![]
    } else {
        vec![ResultSetGrid {
            columns: cols,
            truncated: hit_byte_cap || hit_page_cap || total_rows > rows.len(),
            total_rows_read: total_rows,
            rows,
        }]
    };

    Ok(QueryResultPayload {
        result_sets,
        messages: vec![QueryMessage {
            level: "info".to_string(),
            text: format!("BigQuery job {} finished ({} rows) in {} ms.", job_id, total_rows, elapsed),
            line: None,
        }],
        execution_ms: elapsed,
        engine_ms: Some(elapsed as i64),
        data_scanned_bytes: final_bytes,
        plan_xml,
        plan_tree,
        plan_mode,
        missing_indexes: vec![], server_timings: None, dax_plan: None,
    })
}

pub async fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let url = format!("{}/projects/{}/jobs?stateFilter=RUNNING&allUsers=true&maxResults=50", base, proj);
    let resp = http_client()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery list jobs failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(extract_bq_error(status, &body));
    }
    let out = body
        .get("jobs")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|j| ActiveSessionItem {
                    session_id: j
                        .pointer("/jobReference/jobId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    status: j
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("RUNNING")
                        .to_string(),
                    login_name: j
                        .get("user_email")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    database_name: proj.to_string(),
                    command: "QUERY".to_string(),
                    wait_type: String::new(),
                    blocking_session_id: String::new(),
                    cpu_ms: 0,
                    elapsed_ms: 0,
                    sql_text: j
                        .pointer("/configuration/query/query")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(out)
}

pub async fn kill_session(profile: &ConnectionProfile, job_id: &str) -> Result<String, String> {
    let proj = project_id(profile)?;
    let base = api_base(profile)?;
    let token = resolve_token(profile).await?;
    let mut url = format!("{}/projects/{}/jobs/{}/cancel", base, proj, job_id.trim());
    if !profile.location.trim().is_empty() {
        url.push_str(&format!("?location={}", profile.location.trim()));
    }
    let resp = http_client()?
        .post(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("BigQuery cancel job failed: {}", e))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        return Err(extract_bq_error(status, &body));
    }
    Ok(format!("Cancelled BigQuery job {}", job_id.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::EngineKind;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[tokio::test]
    async fn mock_bigquery_dry_run_and_query_results() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("POST /projects/demo-proj/jobs") {
                        r#"{"jobReference":{"jobId":"job-123","location":"US"},"statistics":{"totalBytesProcessed":"10485760","query":{"statementType":"SELECT"}}}"#
                    } else {
                        r#"{"jobComplete":true,"totalRows":"1","totalBytesProcessed":"10485760","schema":{"fields":[{"name":"ok","type":"INTEGER"}]},"rows":[{"f":[{"v":"42"}]}]}"#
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
            id: "bq-test".to_string(),
            name: "BQ Mock".to_string(),
            group: String::new(),
            engine: EngineKind::Bigquery,
            auth_mode: AuthMode::AccessToken,
            host: format!("http://127.0.0.1:{}", port),
            port: 443,
            database: "analytics".to_string(),
            username: String::new(),
            password: String::new(),
            access_token: "mock-token".to_string(),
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
            project_id: "demo-proj".to_string(),
            location: "US".to_string(),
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

        let res = execute_query(&profile, Some("analytics"), "SELECT 42 AS ok", 100, false, false)
            .await
            .expect("mock bigquery query should succeed");
        assert_eq!(res.result_sets.len(), 1);
        assert_eq!(res.result_sets[0].rows[0][0].as_deref(), Some("42"));
        assert_eq!(res.data_scanned_bytes, Some(10485760));
    }

    #[tokio::test]
    async fn n05_bigquery_rejects_page_two_error_and_cancels_on_timeout() {
        // 1. Page 2 carries an error with HTTP 200 and no nextToken -> MUST error (not return partial rows)
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for step in 0..3 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let body = match step {
                        0 => r#"{"jobReference":{"jobId":"job-p2","location":"US"}}"#,
                        1 => r#"{"jobComplete":true,"totalRows":"2","pageToken":"tok2","schema":{"fields":[{"name":"x","type":"INTEGER"}]},"rows":[{"f":[{"v":"1"}]}]}"#,
                        _ => r#"{"jobComplete":true,"errors":[{"message":"backend page 2 aborted"}]}"#,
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

        let mut profile = ConnectionProfile::default();
        profile.id = "bq-n05".into();
        profile.engine = EngineKind::Bigquery;
        profile.auth_mode = AuthMode::AccessToken;
        profile.host = format!("http://127.0.0.1:{}", port);
        profile.access_token = "tok".into();
        profile.project_id = "demo-proj".into();
        profile.location = "US".into();

        let err = execute_query(&profile, Some("analytics"), "SELECT 1", 100, false, false)
            .await
            .unwrap_err();
        assert!(err.contains("backend page 2 aborted"), "Page 2 error must propagate: {}", err);

        // 2. Timeout cancels job with location
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let cancel_seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_seen_bg = cancel_seen.clone();
        std::thread::spawn(move || {
            for _ in 0..4 {
                if let Ok((mut stream, _)) = listener2.accept() {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("/jobs/job-slow/cancel") && req.contains("location=EU") {
                        cancel_seen_bg.store(true, std::sync::atomic::Ordering::SeqCst);
                        r#"{"job":{"status":{"state":"DONE"}}}"#
                    } else if req.starts_with("POST ") {
                        r#"{"jobReference":{"jobId":"job-slow","location":"EU"}}"#
                    } else {
                        r#"{"jobComplete":false}"#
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

        profile.host = format!("http://127.0.0.1:{}", port2);
        profile.location = "EU".into();
        let terr = execute_query_with_poll_limits(&profile, Some("analytics"), "SELECT 1", 10, false, false, 2, 0)
            .await
            .unwrap_err();
        assert!(terr.contains("timed out") && terr.contains("cancellation confirmed"), "Unexpected timeout msg: {}", terr);
        assert!(cancel_seen.load(std::sync::atomic::Ordering::SeqCst), "Cancel POST with location=EU must be sent");
    }
}
