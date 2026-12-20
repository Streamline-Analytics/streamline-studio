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
const MAX_REST_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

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

    let workspaces = list_workspaces(token).await?;

    // Prefer exact GUID match first
    if let Some(ws) = workspaces
        .iter()
        .find(|w| w.id.eq_ignore_ascii_case(&cleaned))
    {
        return Ok(ws.clone());
    }

    // Exact case-insensitive display name match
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

    let encoded_ws = workspace_name.replace(' ', "%20");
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
        .map_err(|e| format!("Power BI executeQueries request failed: {}", e))?;

    let status = resp.status();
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

/// Trigger a Semantic Model refresh via Power BI REST API (write-gated).
pub async fn refresh_dataset_rest(
    token: &str,
    workspace_id: &str,
    dataset_id: &str,
    refresh_type: &str,
    tables: &[String],
) -> Result<String, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;
    let did = validate_guid(dataset_id, "Dataset")?;
    let canonical_type = normalize_refresh_type(refresh_type)?;
    let url = format!(
        "{}/groups/{}/datasets/{}/refreshes",
        PBI_API_BASE, wid, did
    );
    validate_microsoft_https_url(&url)?;
    let client = build_http_client()?;

    let mut body = json!({
        "type": canonical_type,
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

    let resp = client
        .post(&url)
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Power BI refresh request failed: {}", e))?;

    let status = resp.status();
    let request_id = resp
        .headers()
        .get("x-ms-request-id")
        .or_else(|| resp.headers().get("requestid"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    if status.is_success() {
        Ok(format!(
            "Refresh accepted (HTTP {}){}.",
            status.as_u16(),
            if request_id.is_empty() {
                String::new()
            } else {
                format!(" — request_id: {}", request_id)
            }
        ))
    } else {
        let val: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        Err(extract_pbi_error(&val, status.as_u16()))
    }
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
        .map_err(|e| format!("Power BI refresh history request failed: {}", e))?;

    let status = resp.status();
    let bytes = read_bounded_http_body(resp, MAX_REST_RESPONSE_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid Power BI refresh history JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        return Err(extract_pbi_error(&val, status.as_u16()));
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

#[cfg(test)]
mod tests {
    use super::*;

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
