//! Shared connection pool and bounded retry handling for Fabric metadata.
//! Authorization is attached per request. No credentials live in the client.
use super::{
    read_bounded_http_body, validate_guid, validate_microsoft_https_url, FABRIC_API_BASE,
    MAX_REST_RESPONSE_BYTES,
};
use reqwest::{header::HeaderMap, Client, Method, StatusCode};
use serde_json::Value;
use std::{sync::OnceLock, time::Duration};
use tokio::time::{sleep, timeout};
use url::Url;

const DEADLINE: Duration = Duration::from_secs(180);

fn client() -> Result<&'static Client, String> {
    static POOL: OnceLock<Client> = OnceLock::new();
    if let Some(client) = POOL.get() {
        return Ok(client);
    }
    let ready = Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Could not create Fabric HTTP client.")?;
    Ok(POOL.get_or_init(|| ready))
}

// Only live HTTP transfers count against this budget. A long-running
// operation waiting for Retry-After releases its slot to other items.
static TRANSFERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

async fn request(method: Method, url: &Url, token: &str, limit: usize) -> Result<Reply, String> {
    let client = client()?;
    let mut delay = Duration::from_secs(1);
    loop {
        let transfer = TRANSFERS
            .acquire()
            .await
            .map_err(|_| "Fabric client unavailable.")?;
        let mut req = client
            .request(method.clone(), url.clone())
            .bearer_auth(token);
        if method == Method::POST {
            req = req.header("Content-Length", "0");
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Fabric metadata request failed. {}", e.without_url()))?;
        let status = resp.status();
        if status != StatusCode::TOO_MANY_REQUESTS
            && !(method == Method::GET && matches!(status.as_u16(), 502..=504))
        {
            let headers = resp.headers().clone();
            let bytes = read_bounded_http_body(resp, limit).await?;
            return Ok(Reply {
                status,
                headers,
                bytes,
            });
        }
        let wait = retry_after(resp.headers())
            .unwrap_or(delay)
            .max(Duration::from_secs(1));
        if wait >= DEADLINE {
            return Err(format!(
                "Fabric returned HTTP {}. Retry in {} seconds.",
                status.as_u16(),
                wait.as_secs()
            ));
        }
        drop(resp);
        drop(transfer);
        sleep(wait).await;
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

pub(super) async fn list_page(url: Url, token: &str) -> Result<Option<Value>, String> {
    timeout(DEADLINE, async {
        let resp = request(Method::GET, &url, token, MAX_REST_RESPONSE_BYTES).await?;
        let status = resp.status;
        let bytes = resp.bytes;
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(format!(
                "Fabric list returned HTTP {}. Check workspace access and refresh.",
                status.as_u16()
            ));
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "Invalid Fabric list JSON.".into())
    })
    .await
    .map_err(|_| "Fabric listing timed out. Refresh to retry.")?
}

// Compare the host locally. Never follow, expose or log a returned connection string.
pub async fn fabric_sql_host_matches(
    token: &str,
    workspace: &str,
    item: &super::FabricWorkspaceItem,
    host: &str,
) -> Option<bool> {
    let wid = validate_guid(workspace, "Workspace").ok()?;
    let id = validate_guid(&item.id, "Item").ok()?;
    let (path, pointer) = match item.item_type.to_ascii_lowercase().as_str() {
        "sqlendpoint" => (
            format!("sqlEndpoints/{id}/connectionString"),
            "/connectionString",
        ),
        "warehouse" => (
            format!("warehouses/{id}/connectionString"),
            "/connectionString",
        ),
        "lakehouse" => (
            format!("lakehouses/{id}"),
            "/properties/sqlEndpointProperties/connectionString",
        ),
        _ => return None,
    };
    let url =
        validate_microsoft_https_url(&format!("{FABRIC_API_BASE}/workspaces/{wid}/{path}")).ok()?;
    let resp = timeout(
        Duration::from_secs(20),
        request(Method::GET, &url, token, 1024 * 1024),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status.is_success() {
        return None;
    }
    let metadata: Value = serde_json::from_slice(&resp.bytes).ok()?;
    match_hosts(host, metadata.pointer(pointer)?.as_str()?)
}

fn match_hosts(saved: &str, returned: &str) -> Option<bool> {
    fn canonical(host: &str) -> Option<String> {
        let host = host.trim().to_ascii_lowercase();
        let host = host.strip_prefix("tcp:").unwrap_or(&host);
        let host = host
            .strip_suffix(",1433")
            .or_else(|| host.strip_suffix(":1433"))
            .unwrap_or(host);
        let host = host.strip_suffix('.').unwrap_or(host);
        (!host.is_empty()
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')))
        .then(|| host.to_owned())
    }
    Some(canonical(saved)? == canonical(returned)?)
}

/// Accept an operation ID from the response, then build both endpoints on the
/// original Fabric origin. A Location header cannot choose a new token audience.
fn operation_id(resp: &Reply) -> Result<String, String> {
    let from_header = resp
        .headers
        .get("x-ms-operation-id")
        .and_then(|v| v.to_str().ok());
    let location = resp.headers.get("location").and_then(|v| v.to_str().ok());
    resolve_operation_id(from_header, location)
}

fn resolve_operation_id(id: Option<&str>, location: Option<&str>) -> Result<String, String> {
    let from_url = if let Some(raw) = location {
        let url = validate_microsoft_https_url(raw).map_err(|_| "Invalid Fabric operation URL.")?;
        let base = Url::parse(FABRIC_API_BASE).expect("constant URL");
        // Regional responses use the analysis.windows.net origin. Extract only
        // the validated GUID. Polling always uses the canonical Fabric API.
        let regional = url
            .host_str()
            .is_some_and(|h| h.ends_with(".analysis.windows.net"));
        if (url.origin() != base.origin() && !regional) || url.fragment().is_some() {
            return Err("Unexpected Fabric operation origin.".into());
        }
        // The service can return either /operations/{id} or /v1/operations/{id}.
        let path = url.path().trim_matches('/').to_ascii_lowercase();
        let path = path.strip_prefix("v1/").unwrap_or(&path);
        let path = path.strip_suffix("/result").unwrap_or(path);
        let raw_id = path
            .strip_prefix("operations/")
            .ok_or("Unexpected Fabric operation path.")?;
        Some(validate_guid(raw_id, "Operation").map_err(|_| "Invalid Fabric operation ID.")?)
    } else {
        None
    };
    let Some(raw) = id.or(from_url.as_deref()) else {
        return Err("Fabric operation response omitted its ID and Location.".into());
    };
    let valid = validate_guid(raw, "Operation").map_err(|_| "Invalid Fabric operation ID.")?;
    if from_url.is_some_and(|value| !value.eq_ignore_ascii_case(&valid)) {
        return Err("Fabric operation ID and Location disagree.".into());
    }
    Ok(valid)
}

pub(super) async fn definition(url: Url, token: &str) -> Result<Value, String> {
    timeout(DEADLINE, async {
        let mut resp = request(Method::POST, &url, token, MAX_REST_RESPONSE_BYTES).await?;
        if resp.status == StatusCode::ACCEPTED {
            let id = operation_id(&resp)?;
            let poll = Url::parse(&format!("{FABRIC_API_BASE}/operations/{id}"))
                .map_err(|_| "Invalid Fabric operation.")?;
            let mut backoff = Duration::from_millis(350);
            let mut wait = retry_after(&resp.headers).unwrap_or(backoff);
            drop(resp);
            loop {
                if wait >= DEADLINE {
                    return Err(format!(
                        "Fabric is still preparing the definition. Retry in {} seconds.",
                        wait.as_secs()
                    ));
                }
                sleep(wait.max(Duration::from_millis(250))).await;
                let status = request(Method::GET, &poll, token, 4 * 1024 * 1024).await?;
                if !status.status.is_success() {
                    return Err(format!(
                        "Fabric operation returned HTTP {}.",
                        status.status.as_u16()
                    ));
                }
                backoff = (backoff * 2).min(Duration::from_secs(5));
                wait = retry_after(&status.headers).unwrap_or(backoff);
                let code = status.status;
                let bytes = status.bytes;
                if code == StatusCode::ACCEPTED && bytes.is_empty() {
                    continue;
                }
                let state: Value = serde_json::from_slice(&bytes)
                    .map_err(|_| "Invalid Fabric operation status.")?;
                match state["status"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "succeeded" => break,
                    "notstarted" | "running" | "inprogress" | "undefined" => continue,
                    "cancelled" | "canceled" => {
                        return Err("Fabric cancelled the definition request.".into())
                    }
                    "failed" => return Err("Fabric could not prepare the item definition.".into()),
                    _ => return Err("Unrecognized Fabric operation status.".into()),
                }
            }
            let result = Url::parse(&format!("{poll}/result"))
                .map_err(|_| "Invalid Fabric result endpoint.")?;
            resp = request(Method::GET, &result, token, MAX_REST_RESPONSE_BYTES).await?;
        }
        if resp.status != StatusCode::OK {
            return Err(format!(
                "Fabric getDefinition returned HTTP {}.",
                resp.status.as_u16()
            ));
        }
        let bytes = resp.bytes;
        serde_json::from_slice(&bytes).map_err(|_| "Invalid Fabric definition JSON.".into())
    })
    .await
    .map_err(|_| "Fabric definition timed out. Refresh the workspace to retry.")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_match_is_exact_and_never_parses_credentials_or_urls() {
        let host = "lake.example.invalid";
        assert_eq!(
            match_hosts(host, "TCP:LAKE.example.invalid.,1433"),
            Some(true)
        );
        assert_eq!(match_hosts(host, "lake.example.invalid.alt"), Some(false));
        assert_eq!(match_hosts(host, "other.example.invalid"), Some(false));
        assert_eq!(match_hosts(host, "https://lake.example.invalid"), None);
        assert_eq!(match_hosts(host, "Server=lake.example.invalid;"), None);
        assert_eq!(match_hosts("", ""), None);
    }

    #[test]
    fn operation_requires_a_consistent_fabric_origin_and_id() {
        let id = "00000000-1111-2222-3333-444444444444";
        let url = format!("{FABRIC_API_BASE}/operations/{id}");
        assert_eq!(resolve_operation_id(None, Some(&url)).unwrap(), id);
        assert_eq!(resolve_operation_id(Some(id), None).unwrap(), id);
        let regional = url.replace("api.fabric.microsoft.com", "example.analysis.windows.net");
        assert_eq!(resolve_operation_id(Some(id), Some(&regional)).unwrap(), id);
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "20".parse().unwrap());
        assert_eq!(retry_after(&headers), Some(Duration::from_secs(20)));
        let unversioned = url.replace("/v1/operations/", "/operations/");
        assert_eq!(resolve_operation_id(None, Some(&unversioned)).unwrap(), id);
        assert_eq!(
            resolve_operation_id(Some(id), Some(&format!("{url}/result"))).unwrap(),
            id
        );
        assert!(resolve_operation_id(None, None).is_err());
        assert!(
            resolve_operation_id(Some("11111111-2222-3333-4444-555555555555"), Some(&url)).is_err()
        );
        assert!(resolve_operation_id(
            None,
            Some(&url.replace("api.fabric.microsoft.com", "api.powerbi.com"))
        )
        .is_err());
        assert!(
            resolve_operation_id(None, Some(&url.replace("operations", "workspaces"))).is_err()
        );
    }
}
