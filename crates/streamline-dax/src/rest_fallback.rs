//! Power BI REST API client for:
//! - Workspace & Semantic Model discovery (with Dataset GUID tracking to prevent
//!   duplicate-dataset-name collisions like DaxStudio#1267)
//! - Power BI Pro `executeQueries` fallback when XMLA endpoint is unavailable
//! - Optional write-gated dataset refresh fallback

use crate::models::{DaxColumn, DaxQueryResponse, DaxResultSet, SemanticModelInfo};
use crate::safety::{
    build_safe_microsoft_http_client, normalize_refresh_type, read_bounded_http_body,
    validate_guid, validate_microsoft_https_url, validate_model_object_name,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;

const PBI_API_BASE: &str = "https://api.powerbi.com/v1.0/myorg";
const FABRIC_API_BASE: &str = "https://api.fabric.microsoft.com/v1";
const MAX_REST_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LiveReportInfo {
    pub id: String,
    pub name: String,
    pub dataset_id: String,
    pub report_type: String,
    #[serde(default)]
    pub web_url: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FabricWorkspaceItem {
    pub id: String,
    pub display_name: String,
    pub item_type: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WorkspaceInfo {
    pub id: String,
    pub name: String,
    pub is_on_dedicated_capacity: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_principal_name: Option<String>,
}

fn build_http_client() -> Result<reqwest::Client, String> {
    build_safe_microsoft_http_client(90)
}

/// List all accessible Power BI / Fabric workspaces for the signed-in user.
pub async fn list_workspaces(token: &str) -> Result<Vec<WorkspaceInfo>, String> {
    let url = format!("{}/groups", PBI_API_BASE);
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Power BI workspaces request failed: {}", e))?;

    let status = resp.status();
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid Power BI workspaces JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        return Err(extract_pbi_error(&val, status.as_u16()));
    }

    let mut out = Vec::new();
    if let Some(arr) = val.get("value").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let is_dedicated = item
                .get("isOnDedicatedCapacity")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !id.is_empty() {
                out.push(WorkspaceInfo {
                    id,
                    name,
                    is_on_dedicated_capacity: is_dedicated,
                    tenant_id: None,
                    user_principal_name: None,
                });
            }
        }
    }
    Ok(out)
}

/// Resolve a workspace identifier (either a GUID, a workspace name, or a `powerbi://.../<name>` URI)
/// to its `WorkspaceInfo`.
pub async fn resolve_workspace(token: &str, workspace_ref: &str) -> Result<WorkspaceInfo, String> {
    let cleaned = extract_workspace_segment(workspace_ref);
    if cleaned.is_empty() {
        return Err("Workspace name or GUID is required.".to_string());
    }

    if let Ok(id) = validate_guid(&cleaned, "Workspace") {
        // A guest's workspace may be absent from the global listing. Ask
        // for this ID directly and never match a different workspace by name.
        let url = format!("{PBI_API_BASE}/groups/{id}");
        validate_microsoft_https_url(&url)?;
        let resp = build_http_client()?.get(&url).bearer_auth(token).send().await
            .map_err(|e| format!("Power BI workspace request failed: {}", e.without_url()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!(
                "Power BI could not open this workspace (HTTP {}). Check the signed-in account, tenant and workspace access.",
                status.as_u16()
            ));
        }
        let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
        return workspace_from_response(&id, &bytes);
    }

    // Exact case-insensitive display name match
    let workspaces = list_workspaces(token).await?;
    let matches: Vec<&WorkspaceInfo> = workspaces
        .iter()
        .filter(|w| w.name.eq_ignore_ascii_case(&cleaned))
        .collect();

    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(format!(
            "Power BI workspace '{}' was not found in your accessible workspaces ({} total).",
            cleaned,
            workspaces.len()
        )),
        n => {
            let ids: Vec<String> = matches.iter().map(|w| w.id.clone()).collect();
            Err(format!(
                "Workspace name '{}' matches {} workspaces (IDs: {}). Pass the workspace GUID to disambiguate.",
                cleaned,
                n,
                ids.join(", ")
            ))
        }
    }
}

fn workspace_from_response(id: &str, bytes: &[u8]) -> Result<WorkspaceInfo, String> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|_| "Invalid Power BI workspace response.".to_string())?;
    if !value["id"].as_str().is_some_and(|found| found.eq_ignore_ascii_case(id)) {
        return Err("Power BI did not return the requested workspace.".into());
    }
    let name = value["name"].as_str().filter(|s| !s.trim().is_empty())
        .ok_or("Power BI did not return a workspace name.")?;
    Ok(WorkspaceInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        is_on_dedicated_capacity: value["isOnDedicatedCapacity"].as_bool().unwrap_or(false),
        tenant_id: None,
        user_principal_name: None,
    })
}

/// Extract workspace name/GUID from `powerbi://api.powerbi.com/v1.0/myorg/<Workspace>` or plain string.
pub fn extract_workspace_segment(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches('/');
    if let Some(rest) = trimmed
        .strip_prefix("powerbi://")
        .or_else(|| trimmed.strip_prefix("POWERBI://"))
    {
        // powerbi://api.powerbi.com/v1.0/myorg/<workspace>
        if let Some(idx) = rest.to_ascii_lowercase().find("/myorg/") {
            let ws_enc = &rest[idx + 7..];
            let ws_part = ws_enc.split('?').next().unwrap_or(ws_enc);
            return percent_decode_simple(ws_part);
        }
    }
    percent_decode_simple(trimmed)
}

fn percent_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// List all Semantic Models (Datasets) in a workspace, flagging duplicate display names
/// (solving DaxStudio#1267 by always returning Dataset GUIDs).
pub async fn list_semantic_models(
    token: &str,
    workspace_id: &str,
    workspace_name: &str,
) -> Result<Vec<SemanticModelInfo>, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let url = format!("{}/groups/{}/datasets", PBI_API_BASE, wid);
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Power BI datasets request failed: {}", e))?;

    let status = resp.status();
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid Power BI datasets JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        return Err(extract_pbi_error(&val, status.as_u16()));
    }

    let encoded_ws: String = url::form_urlencoded::byte_serialize(workspace_name.as_bytes()).collect();
    let encoded_ws = encoded_ws.replace('+', "%20");
    let xmla_ep = format!("powerbi://api.powerbi.com/v1.0/myorg/{}", encoded_ws);

    let mut raw_models = Vec::new();
    let mut name_counts: HashMap<String, usize> = HashMap::new();

    if let Some(arr) = val.get("value").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if id.is_empty() {
                continue;
            }
            *name_counts.entry(name.to_ascii_lowercase()).or_insert(0) += 1;
            raw_models.push(SemanticModelInfo {
                id,
                name,
                workspace_id: workspace_id.to_string(),
                workspace_name: workspace_name.to_string(),
                xmla_endpoint: xmla_ep.clone(),
                configured_by: item
                    .get("configuredBy")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                is_refreshable: item
                    .get("isRefreshable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                duplicate_name: false,
            });
        }
    }

    for m in &mut raw_models {
        if name_counts
            .get(&m.name.to_ascii_lowercase())
            .copied()
            .unwrap_or(0)
            > 1
        {
            m.duplicate_name = true;
        }
    }

    Ok(raw_models)
}

/// Resolve a semantic model by Dataset GUID (preferred) or display name.
/// If multiple datasets share a name in the workspace, returns an explicit error listing their GUIDs!
pub fn resolve_model_from_list(
    models: &[SemanticModelInfo],
    model_or_id: &str,
) -> Result<SemanticModelInfo, String> {
    let target = model_or_id.trim();
    if target.is_empty() {
        return Err("Semantic model name or Dataset GUID is required.".to_string());
    }

    // 1. Exact GUID match always wins (solves duplicate display name bug DaxStudio#1267)
    if let Some(m) = models.iter().find(|m| m.id.eq_ignore_ascii_case(target)) {
        return Ok(m.clone());
    }

    // 2. Display name match
    let matches: Vec<&SemanticModelInfo> = models
        .iter()
        .filter(|m| m.name.eq_ignore_ascii_case(target))
        .collect();

    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(format!(
            "Semantic model '{}' not found in workspace ({} models available).",
            target,
            models.len()
        )),
        n => {
            let listing: Vec<String> = matches
                .iter()
                .map(|m| format!("{} (id: {})", m.name, m.id))
                .collect();
            Err(format!(
                "Ambiguous semantic model name '{}': {} models share this name in the workspace [{}]. Specify --dataset-id <GUID> to target the exact model.",
                target,
                n,
                listing.join(", ")
            ))
        }
    }
}

fn model_request_error(status: u16, history: bool) -> Option<String> {
    let reason = match status {
        401 => "Sign in to Power BI again with the account and tenant used to open the workspace.",
        403 if history => "Power BI requires Write permission on this semantic model to view refresh history. Check your account and model permissions.",
        403 => "Check that this account has Read and Build access to the model and that the tenant allows the Execute Queries API.",
        404 => "Check the signed-in tenant and reload the workspace in Object Explorer. The semantic model may have moved or access may have changed.",
        429 => "Power BI is throttling requests. Wait a moment and retry.",
        _ => return None,
    };
    let operation = if history { "refresh history" } else { "model query" };
    Some(format!("Power BI {operation} failed (HTTP {status}). {reason}"))
}

/// Execute a DAX `EVALUATE` query via Power BI REST `executeQueries` (works even on Pro workspaces
/// where XMLA endpoints are disabled).
pub async fn execute_dax_rest(
    token: &str,
    workspace_id: &str,
    dataset_id: &str,
    dax: &str,
    max_rows: usize,
) -> Result<DaxQueryResponse, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let did = validate_guid(dataset_id, "Dataset")?;
    let url = format!(
        "{}/groups/{}/datasets/{}/executeQueries",
        PBI_API_BASE, wid, did
    );
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let started = Instant::now();
    let payload = json!({
        "queries": [{ "query": dax }],
        "serializerSettings": { "includeNulls": true }
    });

    let resp = client
        .post(&url)
        .bearer_auth(token)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Power BI executeQueries request failed: {}", e.without_url()))?;

    let status = resp.status();
    if let Some(error) = model_request_error(status.as_u16(), false) {
        return Err(error);
    }
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid executeQueries response JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        return Err(extract_pbi_error(&val, status.as_u16()));
    }

    let mut result_sets = Vec::new();
    if let Some(results) = val.get("results").and_then(|v| v.as_array()) {
        for r in results {
            if let Some(err) = r.get("error") {
                return Err(extract_pbi_error(err, 400));
            }
            if let Some(tables) = r.get("tables").and_then(|v| v.as_array()) {
                for tbl in tables {
                    let rows_arr = tbl
                        .get("rows")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let total_rows_read = rows_arr.len();
                    let mut col_names: Vec<String> = Vec::new();
                    let mut col_idx: HashMap<String, usize> = HashMap::new();
                    let mut out_rows: Vec<Vec<Option<String>>> = Vec::new();
                    let mut truncated = false;

                    for (idx, row_val) in rows_arr.iter().enumerate() {
                        if max_rows > 0 && idx >= max_rows {
                            truncated = true;
                            break;
                        }
                        if let Some(obj) = row_val.as_object() {
                            for k in obj.keys() {
                                if !col_idx.contains_key(k) {
                                    let pos = col_names.len();
                                    col_names.push(k.clone());
                                    col_idx.insert(k.clone(), pos);
                                    for prev in &mut out_rows {
                                        prev.push(None);
                                    }
                                }
                            }
                            let mut row_cells = vec![None; col_names.len()];
                            for (k, v) in obj {
                                if let Some(&pos) = col_idx.get(k) {
                                    row_cells[pos] = json_cell_to_opt_string(v);
                                }
                            }
                            out_rows.push(row_cells);
                        }
                    }

                    let columns = col_names
                        .into_iter()
                        .map(|name| DaxColumn {
                            name,
                            data_type: "variant".to_string(),
                        })
                        .collect();

                    result_sets.push(DaxResultSet {
                        columns,
                        rows: out_rows,
                        truncated,
                        total_rows_read,
                    });
                }
            }
        }
    }

    Ok(DaxQueryResponse {
        result_sets,
        transport: "powerbi_rest".to_string(),
        execution_ms: started.elapsed().as_millis() as u64,
        warnings: vec![],
        server_timings: None,
        query_plan: None,
    })
}

/// Existing text interface used by external clients.
pub async fn refresh_dataset_rest(
    token: &str,
    workspace_id: &str,
    dataset_id: &str,
    refresh_type: &str,
    tables: &[String],
) -> Result<String, String> {
    submit_dataset_refresh(token, workspace_id, dataset_id, refresh_type, tables)
        .await
        .map(|receipt| receipt.message)
}

fn refresh_payload(refresh_type: &str, tables: &[String]) -> Result<Value, String> {
    if refresh_type.trim().eq_ignore_ascii_case("standard") {
        if !tables.is_empty() {
            return Err("Standard refresh applies to the whole model. Choose an enhanced refresh type to target tables.".into());
        }
        // Power BI's regular on-demand refresh. Any field besides notifyOption
        // switches to enhanced processing. In particular, TMSL 'automatic'
        // may skip every partition that is already in the Ready state.
        return Ok(json!({ "notifyOption": "NoNotification" }));
    }
    let mut body = json!({
        "type": normalize_refresh_type(refresh_type)?,
        "commitMode": "transactional"
    });
    if !tables.is_empty() {
        let mut objs = Vec::with_capacity(tables.len());
        for t in tables {
            let tn = validate_model_object_name(t, "Table")?;
            objs.push(json!({ "table": tn }));
        }
        body["objects"] = Value::Array(objs);
    }
    Ok(body)
}

fn refresh_request_id(headers: &reqwest::header::HeaderMap) -> Option<String> {
    // Location identifies the operation. Read only the GUID from the path.
    // Never follow the returned URL, or expose its query string.
    let header = |key: &str| headers.get(key).and_then(|v| v.to_str().ok());
    let location = header("location")
        .and_then(|v| v.split(['?', '#']).next())
        .and_then(|v| v.trim_end_matches('/').rsplit_once('/'))
        .filter(|(parent, _)| parent.to_ascii_lowercase().ends_with("/refreshes"))
        .map(|(_, id)| id);
    [location, header("x-ms-request-id"), header("requestid")]
        .into_iter()
        .flatten()
        .find_map(|id| validate_guid(id, "Request").ok())
}

pub(crate) async fn submit_dataset_refresh(
    token: &str,
    workspace_id: &str,
    dataset_id: &str,
    refresh_type: &str,
    tables: &[String],
) -> Result<crate::models::RefreshReceipt, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let did = validate_guid(dataset_id, "Dataset")?;
    let url = format!("{PBI_API_BASE}/groups/{wid}/datasets/{did}/refreshes");
    validate_microsoft_https_url(&url)?;
    let body = refresh_payload(refresh_type, tables)?;
    let client = refresh_client()?;
    send_refresh(client.post(url).bearer_auth(token).json(&body)).await
}

fn refresh_client() -> Result<reqwest::Client, String> {
    // A refresh is a write. Do not replay it, or turn a redirect to a GET
    // into a successful submission.
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|e| format!("HTTP client init failed: {e}"))
}

async fn send_refresh(request: reqwest::RequestBuilder) -> Result<crate::models::RefreshReceipt, String> {
    let resp = request.send().await.map_err(|e| {
        format!("Could not confirm the refresh request. Check refresh history before retrying. {}", e.without_url())
    })?;
    let status = resp.status();
    if status == reqwest::StatusCode::ACCEPTED {
        let request_id = refresh_request_id(resp.headers());
        let reference = request_id.as_deref().map(|id| format!(" Request ID {id}.")).unwrap_or_default();
        return Ok(crate::models::RefreshReceipt {
            request_id,
            message: format!("Power BI accepted the refresh request (HTTP 202).{reference} Check refresh history for its status."),
        });
    }
    let code = status.as_u16();
    let reason = match code {
        401 => "Sign in again with the account that opened the workspace.",
        403 => "Check that the account can refresh this model and the app has Dataset.ReadWrite.All access.",
        404 => "Reload the workspace and check the selected tenant and model.",
        409 => "A refresh may already be running. Check refresh history.",
        429 => "Power BI is throttling requests or the refresh limit has been reached. Check the schedule before retrying.",
        400..=499 => {
            let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
            if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                return Err(extract_pbi_error(&val, code));
            }
            "Check for a running refresh and verify that the model supports on-demand refresh."
        }
        _ => return Err(format!("Power BI did not confirm a refresh request (HTTP {code}). Check refresh history before retrying.")),
    };
    Err(format!("Power BI declined the refresh request (HTTP {code}). {reason}"))
}

/// Fetch Semantic Model refresh history (`GET /groups/{wid}/datasets/{did}/refreshes?$top=N`).
pub async fn get_refresh_history(
    token: &str,
    workspace_id: &str,
    dataset_id: &str,
    top: usize,
) -> Result<Vec<crate::models::RefreshHistoryEntry>, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let did = validate_guid(dataset_id, "Dataset")?;
    let capped_top = top.clamp(1, 50);
    let url = format!(
        "{}/groups/{}/datasets/{}/refreshes?$top={}",
        PBI_API_BASE, wid, did, capped_top
    );
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Power BI refresh history request failed: {}", e.without_url()))?;

    let status = resp.status();
    if let Some(error) = model_request_error(status.as_u16(), true) {
        return Err(error);
    }
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid Power BI refresh history JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        return Err(extract_pbi_error(&val, status.as_u16()));
    }

    if !val["value"].is_array() {
        return Err("Power BI did not return a refresh history list. Reload to retry.".into());
    }
    Ok(parse_refresh_history_json(&val))
}

/// Parse Power BI REST `/refreshes` JSON payload into strongly typed `RefreshHistoryEntry` items.
pub fn parse_refresh_history_json(val: &Value) -> Vec<crate::models::RefreshHistoryEntry> {
    let mut out = Vec::new();
    let Some(arr) = val.get("value").and_then(|v| v.as_array()) else {
        return out;
    };
    for item in arr {
        let start_time = item
            .get("startTime")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let end_time = item
            .get("endTime")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let duration_secs = match (
            chrono::DateTime::parse_from_rfc3339(&start_time),
            chrono::DateTime::parse_from_rfc3339(&end_time),
        ) {
            (Ok(s), Ok(e)) => Some((e - s).num_seconds().max(0) as u64),
            _ => None,
        };
        let service_exception_json = item
            .get("serviceExceptionJson")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let error_message = extract_refresh_exception_message(&service_exception_json);
        let id = item
            .get("id")
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                other => other.to_string(),
            })
            .unwrap_or_default();

        out.push(crate::models::RefreshHistoryEntry {
            request_id: item
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            id,
            refresh_type: item
                .get("refreshType")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown")
                .to_string(),
            status: item
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown")
                .to_string(),
            start_time,
            end_time,
            duration_secs,
            error_message,
            service_exception_json,
        });
    }
    out
}

fn extract_refresh_exception_message(raw_json: &str) -> String {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(desc) = val.get("errorDescription").and_then(|v| v.as_str()) {
            if !desc.trim().is_empty() {
                return desc.trim().to_string();
            }
        }
        if let Some(msg) = val
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
        {
            if !msg.trim().is_empty() {
                return msg.trim().to_string();
            }
        }
    }
    trimmed.chars().take(240).collect()
}

fn json_cell_to_opt_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        other => Some(other.to_string()),
    }
}

/// Extract rich nested Power BI DAX error messages (`error.pbi.error.details[*].detail.value`).
pub fn extract_pbi_error(val: &Value, status_code: u16) -> String {
    let mut parts: Vec<String> = Vec::new();
    let root = val.get("error").unwrap_or(val);

    if let Some(msg) = root.get("message").and_then(|v| v.as_str()) {
        if !msg.is_empty() {
            parts.push(msg.to_string());
        }
    }
    if let Some(pbi) = root.get("pbi.error") {
        if let Some(code) = pbi.get("code").and_then(|v| v.as_str()) {
            if !code.is_empty() {
                parts.push(format!("[{}]", code));
            }
        }
        if let Some(details) = pbi.get("details").and_then(|v| v.as_array()) {
            for d in details {
                if let Some(dv) = d
                    .get("detail")
                    .and_then(|x| x.get("value"))
                    .and_then(|v| v.as_str())
                {
                    if !dv.is_empty() && !parts.contains(&dv.to_string()) {
                        parts.push(dv.to_string());
                    }
                }
            }
        }
    }
    if parts.is_empty() {
        format!("Power BI API error (HTTP {}): {}", status_code, val)
    } else {
        format!("Power BI API error (HTTP {}): {}", status_code, parts.join(" — "))
    }
}

/// List all reports in a Power BI / Fabric workspace (`GET /groups/{id}/reports`).
/// Match against traced semantic models via `report.dataset_id`.
pub async fn list_workspace_reports(
    token: &str,
    workspace_id: &str,
) -> Result<Vec<LiveReportInfo>, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let url = format!("{}/groups/{}/reports", PBI_API_BASE, wid);
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Power BI reports list request failed: {}", e))?;
    let status = resp.status();
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid Power BI reports JSON (HTTP {}): {}", status, e))?;
    if !status.is_success() {
        return Err(extract_pbi_error(&val, status.as_u16()));
    }

    let mut out = Vec::new();
    if let Some(arr) = val.get("value").and_then(|v| v.as_array()) {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let dataset_id = item
                .get("datasetId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let report_type = item
                .get("reportType")
                .and_then(|v| v.as_str())
                .unwrap_or("PowerBIReport")
                .to_string();
            let web_url = item
                .get("webUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !id.is_empty() && !name.is_empty() {
                out.push(LiveReportInfo {
                    id,
                    name,
                    dataset_id,
                    report_type,
                    web_url,
                });
            }
        }
    }
    Ok(out)
}

/// Export a Power BI report as `.pbix` bytes strictly in memory (`GET /groups/{id}/reports/{rid}/Export`),
/// capped at 64 MB so huge live reports can never OOM the client.
pub async fn export_pbi_report_pbix_bytes(
    token: &str,
    workspace_id: &str,
    report_id: &str,
) -> Result<Vec<u8>, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let rid = validate_guid(report_id, "Report")?;
    let url = format!("{}/groups/{}/reports/{}/Export", PBI_API_BASE, wid, rid);
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let resp = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Power BI report export failed: {}", e))?;
    let status = resp.status();
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    if !status.is_success() {
        let msg = serde_json::from_slice::<Value>(&bytes)
            .map(|v| extract_pbi_error(&v, status.as_u16()))
            .unwrap_or_else(|_| format!("Power BI Export failed (HTTP {})", status.as_u16()));
        return Err(msg);
    }
    Ok(bytes)
}

/// Fetch a Microsoft Fabric Report PBIR definition via `POST /v1/workspaces/{wid}/reports/{rid}/getDefinition`
/// (handles both immediate HTTP 200 and HTTP 202 Long-Running Operation polling safely).
pub async fn fetch_fabric_report_definition(
    fabric_token: &str,
    workspace_id: &str,
    report_id: &str,
    report_name: &str,
) -> Result<crate::e2e_lineage::ParsedPbipReport, String> {
    let parts = fetch_fabric_definition_parts(fabric_token, workspace_id, "reports", report_id, None).await?;
    Ok(crate::e2e_lineage::parse_pbir_files_from_memory(report_name, &parts))
}

/// Lightweight Microsoft Fabric workspace descriptor (`GET /v1/workspaces`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct FabricWorkspaceInfo {
    pub id: String,
    pub display_name: String,
}

/// Keep the original endpoint, scope and filters on every page. Only the opaque token
/// is taken from the server's continuation link, never a new bearer-token destination.
fn fabric_next_token(page: &Value, base: &url::Url) -> Result<Option<String>, String> {
    let token = page
        .get("continuationToken")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    let uri = page
        .get("continuationUri")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if let Some(uri) = uri {
        let next = validate_microsoft_https_url(uri)
            .map_err(|_| "Fabric returned an invalid continuation URL.")?;
        if next.origin() != base.origin()
            || !next
                .path()
                .trim_end_matches('/')
                .eq_ignore_ascii_case(base.path().trim_end_matches('/'))
        {
            return Err("Fabric continuation URL changed the requested collection.".into());
        }
        if token.is_none() {
            return next
                .query_pairs()
                .find(|(key, val)| key.eq_ignore_ascii_case("continuationToken") && !val.is_empty())
                .map(|(_, val)| Some(val.into_owned()))
                .ok_or_else(|| "Fabric continuation URL omitted its token.".into());
        }
    }
    Ok(token.map(str::to_owned))
}

async fn fabric_list_pages<F, Fut>(
    base: url::Url,
    mut fetch: F,
) -> Result<Option<Vec<FabricWorkspaceItem>>, String>
where
    F: FnMut(url::Url) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Value>, String>>,
{
    let mut tokens = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut url = base.clone();
    loop {
        let Some(page) = fetch(url).await? else {
            return if tokens.is_empty() {
                Ok(None)
            } else {
                Err("Incomplete Fabric list. A continuation page returned HTTP 404.".into())
            };
        };
        let items = page["value"]
            .as_array()
            .ok_or("Invalid Fabric list response (expected value array).")?;
        for item in items {
            let field = |name: &str| item[name].as_str().unwrap_or("").trim().to_owned();
            let id = field("id");
            let display_name = field("displayName");
            if id.is_empty() || display_name.is_empty() {
                return Err("Invalid Fabric list entry (missing id or displayName).".into());
            }
            if ids.insert(id.to_ascii_lowercase()) {
                out.push(FabricWorkspaceItem {
                    id,
                    display_name,
                    item_type: field("type"),
                    description: field("description"),
                });
            }
        }
        let Some(token) = fabric_next_token(&page, &base)? else {
            return Ok(Some(out));
        };
        if !tokens.insert(token.clone()) {
            return Err("Incomplete Fabric list (repeated continuation token).".into());
        }
        url = base.clone();
        url.query_pairs_mut()
            .append_pair("continuationToken", &token);
    }
}

mod fabric_http;
pub use fabric_http::fabric_sql_host_matches;

async fn fabric_list(
    fabric_token: &str,
    base: url::Url,
) -> Result<Option<Vec<FabricWorkspaceItem>>, String> {
    fabric_list_pages(base, |url| fabric_http::list_page(url, fabric_token)).await
}

pub async fn list_fabric_workspaces(
    fabric_token: &str,
) -> Result<Vec<FabricWorkspaceInfo>, String> {
    let url = validate_microsoft_https_url(&format!("{}/workspaces", FABRIC_API_BASE))?;
    Ok(fabric_list(fabric_token, url)
        .await?
        .ok_or("Fabric workspace discovery returned HTTP 404.")?
        .into_iter()
        .map(|ws| FabricWorkspaceInfo {
            id: ws.id,
            display_name: ws.display_name,
        })
        .collect())
}

/// Enumerate the whole workspace, including nested folders and every continuation page.
pub async fn list_fabric_workspace_items(
    fabric_token: &str,
    workspace_id: &str,
    item_type: Option<&str>,
) -> Result<Vec<FabricWorkspaceItem>, String> {
    try_list_fabric_workspace_items(fabric_token, workspace_id, item_type).await?
        .ok_or_else(|| "Fabric inventory returned HTTP 404. Check the workspace and signed-in account.".into())
}

/// Only a 404 on the first request marks the inventory as unavailable.
/// A missing subsequent page is a failed scan, never an empty workspace.
pub async fn try_list_fabric_workspace_items(
    fabric_token: &str,
    workspace_id: &str,
    item_type: Option<&str>,
) -> Result<Option<Vec<FabricWorkspaceItem>>, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let mut url =
        validate_microsoft_https_url(&format!("{}/workspaces/{}/items", FABRIC_API_BASE, wid))?;
    url.query_pairs_mut().append_pair("recursive", "true");
    if let Some(t) = item_type.map(str::trim).filter(|s| !s.is_empty()) {
        if !t.chars().all(|c| c.is_ascii_alphanumeric()) || t.len() > 64 {
            return Err("Invalid Fabric item type.".into());
        }
        url.query_pairs_mut().append_pair("type", t);
    }
    fabric_list(fabric_token, url).await
}

#[cfg(test)]
mod fabric_listing_tests {
    use super::*;

    #[tokio::test]
    async fn follows_uri_and_token_beyond_five_pages_and_preserves_filters() {
        let base = url::Url::parse(
            "https://api.fabric.microsoft.com/v1/workspaces/w/items?recursive=true&type=Notebook",
        )
        .unwrap();
        let mut page = 0;
        let items = fabric_list_pages(base.clone(), |url| {
            let params: HashMap<_,_> = url.query_pairs().collect();
            assert_eq!(params["recursive"], "true");
            assert_eq!(params["type"], "Notebook");
            if page != 0 { assert_eq!(params["continuationToken"], format!("{}+/=", page)); }
            page += 1;
            let mut obj = json!({"value":[{"id":page.to_string(),"displayName":"same name","type":"Notebook"},
                                         {"id":"1","displayName":"same name","type":"Notebook"}]});
            if page == 1 {
                obj["continuationUri"] = json!(format!("{}&continuationToken=1%2B%2F%3D", base));
            } else if page < 7 {
                obj["continuationToken"] = json!(format!("{}+/=", page));
            }
            std::future::ready(Ok(Some(obj)))
        }).await.unwrap().unwrap();
        assert_eq!(items.len(), 7);
    }

    #[tokio::test]
    async fn missing_workspace_empty_inventory_and_broken_page_are_distinct() {
        let base = url::Url::parse("https://api.fabric.microsoft.com/v1/workspaces").unwrap();
        let missing = fabric_list_pages(base.clone(), |_| std::future::ready(Ok(None))).await.unwrap();
        assert!(missing.is_none());
        let empty = fabric_list_pages(base.clone(), |_| std::future::ready(Ok(Some(json!({"value":[]}))))).await.unwrap();
        assert!(empty.unwrap().is_empty());
        let interrupted = fabric_list_pages(base, |u| std::future::ready(Ok(
            u.query().is_none().then(|| json!({"value":[],"continuationToken":"next"}))
        ))).await;
        assert!(interrupted.unwrap_err().contains("continuation page"));
    }

    #[tokio::test]
    async fn never_reports_a_broken_or_looping_list_as_complete() {
        let base = url::Url::parse("https://api.fabric.microsoft.com/v1/workspaces").unwrap();
        for bad in [
            json!({}),
            json!({"value":[],"continuationToken":"repeated"}),
            json!({"value":[],"continuationUri":"https://example.org/v1/workspaces"}),
            json!({"value":[],"continuationUri":"https://api.fabric.microsoft.com/v1/other"}),
        ] {
            assert!(
                fabric_list_pages(base.clone(), |_| std::future::ready(Ok(Some(bad.clone()))))
                    .await
                    .is_err()
            );
        }
    }
}

/// Shared bounded Fabric `getDefinition` fetcher for Reports, Notebooks (`format=ipynb`), and Data Pipelines.
/// Validates every LRO poll URL against `validate_microsoft_https_url` to prevent SSRF/token leakage.
pub async fn fetch_fabric_definition_parts(
    fabric_token: &str,
    workspace_id: &str,
    resource_plural: &str,
    item_id: &str,
    format_param: Option<&str>,
) -> Result<Vec<(String, String)>, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let iid = validate_guid(item_id, "Item")?;
    let allowed_res = match resource_plural {
        "reports" | "notebooks" | "dataPipelines" | "copyJobs" | "items" => resource_plural,
        other => return Err(format!("Unsupported Fabric resource '{}'.", other)),
    };
    let url = match format_param.map(str::trim).filter(|s| !s.is_empty()) {
        Some(fmt) => {
            if !fmt.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') || fmt.len() > 32 {
                return Err(format!("Invalid Fabric definition format '{}'.", fmt));
            }
            format!(
                "{}/workspaces/{}/{}/{}/getDefinition?format={}",
                FABRIC_API_BASE, wid, allowed_res, iid, fmt
            )
        }
        None => format!(
            "{}/workspaces/{}/{}/{}/getDefinition",
            FABRIC_API_BASE, wid, allowed_res, iid
        ),
    };
    let val = fabric_http::definition(validate_microsoft_https_url(&url)?, fabric_token).await?;
    Ok(decode_fabric_definition_parts(&val))
}

/// Decode base64 `definition.parts[]` from a Fabric `getDefinition` payload into `(path, utf8_text)` pairs.
pub fn decode_fabric_definition_parts(val: &Value) -> Vec<(String, String)> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let mut out = Vec::new();
    let Some(parts) = val
        .pointer("/definition/parts")
        .and_then(|v| v.as_array())
    else {
        return out;
    };
    let mut total_decoded = 0usize;
    const MAX_DECODED: usize = 32 * 1024 * 1024;
    for part in parts {
        let path = part
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let payload = part
            .get("payload")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let payload_type = part
            .get("payloadType")
            .and_then(|v| v.as_str())
            .unwrap_or("InlineBase64");
        if path.is_empty() || payload.is_empty() {
            continue;
        }
        let decoded = if payload_type.eq_ignore_ascii_case("InlineBase64") {
            match STANDARD.decode(payload.trim()) {
                Ok(b) => b,
                Err(_) => continue,
            }
        } else {
            payload.as_bytes().to_vec()
        };
        if total_decoded.saturating_add(decoded.len()) > MAX_DECODED {
            break;
        }
        total_decoded += decoded.len();
        if let Ok(text) = String::from_utf8(decoded) {
            out.push((path, text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_refresh_uses_only_notify_option_and_cannot_expand_a_table_request() {
        assert_eq!(refresh_payload("standard", &[]).unwrap(), json!({"notifyOption":"NoNotification"}));
        let tables = vec!["Orders".to_owned()];
        assert!(refresh_payload("standard", &tables).is_err());
        assert!(refresh_payload("other", &[]).is_err());
        assert_eq!(refresh_payload("automatic", &[]).unwrap(),
            json!({"type":"automatic", "commitMode":"transactional"}));
        assert_eq!(refresh_payload("dataonly", &tables).unwrap(),
            json!({"type":"dataOnly", "commitMode":"transactional", "objects":[{"table":"Orders"}]}));
    }

    #[test]
    fn refresh_tracks_only_an_operation_guid_and_never_the_raw_location() {
        let mut headers = reqwest::header::HeaderMap::new();
        let operation = uuid::Uuid::new_v4().to_string();
        let correlation = uuid::Uuid::new_v4().to_string();
        headers.insert("x-ms-request-id", correlation.parse().unwrap());
        headers.insert("location", format!("/groups/example/datasets/demo/refreshes/{operation}?q=test").parse().unwrap());
        assert_eq!(refresh_request_id(&headers), Some(operation));
        headers.insert("location", "/abc/def".parse().unwrap());
        assert_eq!(refresh_request_id(&headers), Some(correlation));
        headers.insert("x-ms-request-id", "unexpected".parse().unwrap());
        assert_eq!(refresh_request_id(&headers), None);
    }

    #[tokio::test]
    async fn only_202_confirms_submission_and_a_redirect_cannot_replay_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for status in ["202 Accepted", "200 OK", "307 Temporary Redirect", "403 Forbidden"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = listener.local_addr().unwrap();
            let request_id = uuid::Uuid::new_v4().to_string();
            let reply = format!("HTTP/1.1 {status}\r\nLocation: http://{host}/refreshes/{request_id}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let server = tokio::spawn(async move {
                let (mut conn, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                while !buf.ends_with(b"}") {
                    assert!(buf.len() < 8192);
                    assert!(conn.read_buf(&mut buf).await.unwrap() > 0);
                }
                let request = String::from_utf8(buf).unwrap();
                assert!(request.starts_with("POST /refreshes HTTP/1.1"));
                assert!(request.ends_with(r#"{"notifyOption":"NoNotification"}"#));
                conn.write_all(reply.as_bytes()).await.unwrap();
                drop(conn);
                assert!(tokio::time::timeout(std::time::Duration::from_millis(150), listener.accept()).await.is_err());
            });
            let payload = refresh_payload("standard", &[]).unwrap();
            let request = refresh_client().unwrap().post(format!("http://{host}/refreshes")).json(&payload);
            let result = tokio::time::timeout(std::time::Duration::from_secs(5), send_refresh(request)).await.unwrap();
            server.await.unwrap();
            if status.starts_with("202") {
                assert_eq!(result.unwrap().request_id, Some(request_id));
            } else {
                assert!(result.unwrap_err().contains(&status[..3]));
            }
        }
    }

    #[test]
    fn direct_workspace_response_cannot_redirect_to_a_different_workspace() {
        let id = uuid::Uuid::new_v4().to_string();
        let body = json!({"id": id, "name": "Demo", "isOnDedicatedCapacity": true}).to_string();
        let ws = workspace_from_response(&id, body.as_bytes()).unwrap();
        assert_eq!(ws.name, "Demo");
        assert!(ws.is_on_dedicated_capacity);
        assert!(workspace_from_response("other", body.as_bytes()).is_err());
        assert!(workspace_from_response(&id, b"{}").is_err());
    }

    #[test]
    fn history_errors_distinguish_access_from_discovery_and_throttling() {
        assert!(model_request_error(401, true).unwrap().contains("Sign in"));
        assert!(model_request_error(403, true).unwrap().contains("Write permission"));
        assert!(model_request_error(403, false).unwrap().contains("Build"));
        assert!(model_request_error(404, true).unwrap().contains("tenant"));
        assert!(model_request_error(429, true).unwrap().contains("retry"));
        assert!(model_request_error(200, true).is_none());
    }

    #[test]
    fn parses_refresh_history_with_duration_and_exception_detail() {
        let payload = json!({
            "value": [
                {
                    "requestId": "req-1",
                    "id": 101,
                    "refreshType": "Scheduled",
                    "status": "Completed",
                    "startTime": "2026-12-20T01:00:00Z",
                    "endTime": "2026-12-20T01:04:30Z"
                },
                {
                    "requestId": "req-2",
                    "id": "102",
                    "refreshType": "OnDemand",
                    "status": "Failed",
                    "startTime": "2026-12-20T02:00:00Z",
                    "endTime": "2026-12-20T02:01:00Z",
                    "serviceExceptionJson": "{\"errorDescription\":\"Credentials have expired\"}"
                }
            ]
        });
        let entries = parse_refresh_history_json(&payload);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].duration_secs, Some(270));
        assert_eq!(entries[1].status, "Failed");
        assert_eq!(entries[1].error_message, "Credentials have expired");
    }
}
