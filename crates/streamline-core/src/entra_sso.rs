//! Native Microsoft Entra ID Interactive Browser SSO (OAuth2 Authorization Code + PKCE).
//! Works across Microsoft Fabric, Azure SQL, and Azure Databricks with zero `az` CLI dependency,
//! multi-tenant isolation, and per-connection refresh tokens stored securely in the OS Keychain.

use crate::store;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use once_cell::sync::Lazy;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Microsoft's official first-party public client IDs supporting `http://localhost:<port>`
/// loopback redirects with PKCE on all Entra ID tenants without requiring custom app registration.
/// - `ENTRA_PUBLIC_CLIENT_ID` (Azure CLI): Fabric SQL / Azure SQL / Databricks
/// - `ENTRA_POWERBI_CLIENT_ID` (Power BI PowerShell): Power BI / Fabric XMLA endpoints (`pbidedicated`)
///   with full Power BI delegated scopes (`Dataset.ReadWrite.All`, `Workspace.ReadWrite.All`, etc.)
///   so strict enterprise Fabric capacities never reject XMLA with HTTP 401.
const ENTRA_PUBLIC_CLIENT_ID: &str = "04b07795-8ddb-461a-bbee-02f9e1bf7b46";
const ENTRA_POWERBI_CLIENT_ID: &str = "23d8f6bd-1eb0-4cc2-a08c-7bf525c67bcd";

pub const SCOPE_SQL: &str = "https://database.windows.net//.default offline_access";
pub const SCOPE_DATABRICKS: &str = "2ff814a6-3304-4ab8-85cb-cd0e6f879c1d/.default offline_access";
pub const SCOPE_POWERBI: &str = "https://analysis.windows.net/powerbi/api/.default offline_access";
pub const TAG_SQL: &str = "entra_refresh_sql";
pub const TAG_DATABRICKS: &str = "entra_refresh_databricks";
pub const TAG_POWERBI: &str = "entra_refresh_powerbi_v2";

fn client_id_for_tag(resource_tag: &str) -> &'static str {
    if resource_tag == TAG_POWERBI {
        ENTRA_POWERBI_CLIENT_ID
    } else {
        ENTRA_PUBLIC_CLIENT_ID
    }
}

static ACCESS_TOKEN_CACHE: Lazy<Mutex<HashMap<(String, String), (String, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub fn clear_cached_token(profile_id: &str) {
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        map.retain(|(id, _), _| id != profile_id);
    }
}

fn cache_key(profile_id: &str, resource_tag: &str) -> (String, String) {
    let id = if profile_id.trim().is_empty() {
        "__ephemeral__".to_string()
    } else {
        profile_id.trim().to_string()
    };
    (id, resource_tag.to_string())
}

fn normalize_tenant(tenant_id: &str) -> Result<String, String> {
    let t = tenant_id.trim();
    if t.is_empty() {
        return Ok("organizations".to_string());
    }
    if t.len() > 128
        || t.contains("..")
        || !t
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return Err("Invalid Microsoft Entra Tenant ID format.".to_string());
    }
    Ok(t.to_string())
}

pub fn generate_pkce_pair() -> (String, String) {
    let mut raw = [0u8; 32];
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    raw[..16].copy_from_slice(a.as_bytes());
    raw[16..].copy_from_slice(b.as_bytes());
    let verifier = URL_SAFE_NO_PAD.encode(raw);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

fn open_system_browser(url: &str) -> Result<(), String> {
    crate::platform::open_https_url(url, Some("login.microsoftonline.com"))
}

async fn exchange_token_endpoint(
    token_url: &str,
    form_params: &[(&str, &str)],
) -> Result<(String, Option<String>, u64), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client init failed: {}", e))?;

    let resp = client
        .post(token_url)
        .form(form_params)
        .send()
        .await
        .map_err(|e| format!("Entra ID token request failed: {}", e))?;

    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid JSON from Entra ID (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        let err_desc = val
            .get("error_description")
            .or_else(|| val.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("Authentication rejected by Microsoft Entra ID");
        return Err(format!("Entra ID sign-in failed: {}", err_desc));
    }

    let access_token = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Entra ID response missing access_token".to_string())?
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let expires_in = val
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);

    Ok((access_token, refresh_token, expires_in))
}

async fn refresh_with_token(
    tenant: &str,
    client_id: &str,
    scope: &str,
    refresh_token: &str,
) -> Result<(String, Option<String>, u64), String> {
    let token_url = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        tenant
    );
    exchange_token_endpoint(
        &token_url,
        &[
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("scope", scope),
        ],
    )
    .await
}

/// Launches the interactive Microsoft Entra ID Browser SSO flow (with MFA support),
/// caches the resulting access token, and saves the refresh token to the OS Keychain.
pub async fn interactive_sign_in(
    profile_id: &str,
    tenant_id: &str,
    login_hint: &str,
    scope: &str,
    resource_tag: &str,
    force_account_picker: bool,
) -> Result<String, String> {
    let tenant = normalize_tenant(tenant_id)?;
    let (verifier, challenge) = generate_pkce_pair();
    let state = uuid::Uuid::new_v4().to_string();

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed binding local SSO callback port: {}", e))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed reading SSO callback port: {}", e))?
        .port();
    let redirect_uri = format!("http://localhost:{}", port);

    let mut auth_url = url::Url::parse(&format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/authorize",
        tenant
    ))
    .map_err(|e| format!("Invalid Entra tenant '{}': {}", tenant, e))?;

    let client_id = client_id_for_tag(resource_tag);
    {
        let mut qp = auth_url.query_pairs_mut();
        qp.append_pair("client_id", client_id);
        qp.append_pair("response_type", "code");
        qp.append_pair("redirect_uri", &redirect_uri);
        qp.append_pair("response_mode", "query");
        qp.append_pair("scope", scope);
        qp.append_pair("state", &state);
        qp.append_pair("code_challenge", &challenge);
        qp.append_pair("code_challenge_method", "S256");
        if !login_hint.trim().is_empty() {
            qp.append_pair("login_hint", login_hint.trim());
        }
        if force_account_picker {
            qp.append_pair("prompt", "select_account");
        }
    }

    open_system_browser(auth_url.as_str())?;

    // Wait up to 3 minutes for the user to finish MFA in their browser.
    // Loop to ignore spurious browser requests (e.g. `/favicon.ico`) and accept both
    // `GET ?code=...` (`query`) and `POST` form bodies (`form_post`).
    let deadline = Instant::now() + Duration::from_secs(180);
    let (mut sock, raw_req) = loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "Microsoft Entra ID browser sign-in timed out after 3 minutes.".to_string())?;
        let (mut s, _) = tokio::time::timeout(remaining, listener.accept())
            .await
            .map_err(|_| "Microsoft Entra ID browser sign-in timed out after 3 minutes.".to_string())?
            .map_err(|e| format!("SSO callback accept failed: {}", e))?;

        let mut buf = vec![0u8; 32 * 1024];
        let n = s.read(&mut buf).await.unwrap_or(0);
        let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
        let first_line = req_str.lines().next().unwrap_or("");
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");
        if target.starts_with("/favicon.ico") {
            let _ = s
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }
        break (s, req_str);
    };

    let first_line = raw_req.lines().next().unwrap_or("");
    let method = first_line.split_whitespace().next().unwrap_or("GET");
    let req_target = first_line.split_whitespace().nth(1).unwrap_or("/");

    let mut code: Option<String> = None;
    let mut returned_state: Option<String> = None;
    let mut err_msg: Option<String> = None;

    if method.eq_ignore_ascii_case("POST") {
        let body = raw_req
            .split_once("\r\n\r\n")
            .or_else(|| raw_req.split_once("\n\n"))
            .map(|(_, b)| b)
            .unwrap_or("");
        for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => returned_state = Some(v.into_owned()),
                "error_description" => err_msg = Some(v.into_owned()),
                "error" if err_msg.is_none() => err_msg = Some(v.into_owned()),
                _ => {}
            }
        }
    } else {
        let parsed_cb = url::Url::parse(&format!("http://localhost{}", req_target))
            .map_err(|e| format!("Malformed SSO callback URL: {}", e))?;
        for (k, v) in parsed_cb.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => returned_state = Some(v.into_owned()),
                "error_description" => err_msg = Some(v.into_owned()),
                "error" if err_msg.is_none() => err_msg = Some(v.into_owned()),
                _ => {}
            }
        }
    }

    let ok_html = "<!doctype html><html><body style=\"font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#090d16;color:#f1f5f9;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><div style=\"text-align:center;max-width:420px;padding:28px;border:1px solid #334155;border-radius:12px;background:#0f1624\"><h2 style=\"margin:0 0 8px;color:#4A7AFF\">Streamline Studio</h2><p style=\"margin:0;color:#cbd5e1\">Microsoft Entra ID sign-in complete. You can close this tab and return to Streamline Studio.</p></div></body></html>";
    let fail_html = "<!doctype html><html><body style=\"font-family:-apple-system,BlinkMacSystemFont,sans-serif;background:#090d16;color:#f1f5f9;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><div style=\"text-align:center;max-width:420px;padding:28px;border:1px solid #ef4444;border-radius:12px;background:#0f1624\"><h2 style=\"margin:0 0 8px;color:#f87171\">Sign-in Cancelled</h2><p style=\"margin:0;color:#cbd5e1\">Microsoft sign-in did not complete. Return to Streamline Studio to see details.</p></div></body></html>";
    let body_html = if code.is_some() && err_msg.is_none() {
        ok_html
    } else {
        fail_html
    };
    let http_resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body_html.len(),
        body_html
    );
    let _ = sock.write_all(http_resp.as_bytes()).await;

    if let Some(err) = err_msg {
        return Err(format!("Microsoft Entra ID sign-in failed: {}", err));
    }
    if returned_state.as_deref() != Some(state.as_str()) {
        return Err("Microsoft Entra ID SSO state mismatch (possible interrupted flow).".into());
    }
    let auth_code = code.ok_or_else(|| "Microsoft Entra ID did not return an authorization code.".to_string())?;

    let token_url = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        tenant
    );
    let (access_token, refresh_token, expires_in) = exchange_token_endpoint(
        &token_url,
        &[
            ("client_id", client_id),
            ("grant_type", "authorization_code"),
            ("code", &auth_code),
            ("redirect_uri", &redirect_uri),
            ("code_verifier", &verifier),
            ("scope", scope),
        ],
    )
    .await?;

    save_tokens(profile_id, resource_tag, &access_token, refresh_token.as_deref(), expires_in);
    Ok(access_token)
}

fn save_tokens(
    profile_id: &str,
    resource_tag: &str,
    access_token: &str,
    refresh_token: Option<&str>,
    expires_in: u64,
) {
    let ttl = expires_in.saturating_sub(120).max(60);
    let key = cache_key(profile_id, resource_tag);
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        map.insert(key, (access_token.to_string(), Instant::now() + Duration::from_secs(ttl)));
    }
    if !profile_id.trim().is_empty() {
        if let Some(rt) = refresh_token {
            store::store_secret(profile_id, resource_tag, rt);
        }
    }
}

/// Obtain a valid Entra ID access token for this connection:
/// 1. Return in-memory cached token if still fresh
/// 2. Silently refresh using this connection's per-profile Keychain refresh token
/// 3. Launch interactive browser SSO (MFA) if no valid refresh token exists
pub async fn get_access_token(
    profile_id: &str,
    tenant_id: &str,
    login_hint: &str,
    scope: &str,
    resource_tag: &str,
) -> Result<String, String> {
    let key = cache_key(profile_id, resource_tag);
    if let Ok(map) = ACCESS_TOKEN_CACHE.lock() {
        if let Some((tok, exp)) = map.get(&key) {
            if Instant::now() < *exp {
                return Ok(tok.clone());
            }
        }
    }

    let tenant = normalize_tenant(tenant_id)?;

    // Attempt silent refresh from OS Keychain
    let client_id = client_id_for_tag(resource_tag);
    if !profile_id.trim().is_empty() {
        if let Some(rt) = store::load_secret(profile_id, resource_tag) {
            if !rt.trim().is_empty() {
                if let Ok((at, new_rt, exp)) = refresh_with_token(&tenant, client_id, scope, &rt).await {
                    save_tokens(
                        profile_id,
                        resource_tag,
                        &at,
                        new_rt.as_deref().or(Some(&rt)),
                        exp,
                    );
                    return Ok(at);
                }
            }
        }
    }

    interactive_sign_in(profile_id, tenant_id, login_hint, scope, resource_tag, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_tenant_and_non_microsoft_urls() {
        assert!(normalize_tenant("organizations").is_ok());
        assert!(normalize_tenant("contoso.onmicrosoft.com").is_ok());
        assert!(normalize_tenant("../evil").is_err());
        assert!(normalize_tenant("a@evil.com#").is_err());
        assert!(open_system_browser("file:///etc/passwd").is_err());
        assert!(open_system_browser("https://evil.example/login").is_err());
    }

    #[test]
    fn pkce_pair_generates_valid_s256_challenge() {
        let (v, c) = generate_pkce_pair();
        assert_eq!(v.len(), 43);
        assert_eq!(c.len(), 43);
        assert!(!v.contains('='));
        assert!(!c.contains('='));
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(v.as_bytes()));
        assert_eq!(c, expected);
    }

    #[tokio::test]
    async fn mock_oauth2_token_exchange_parses_tokens() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = r#"{"access_token":"mock-entra-at","refresh_token":"mock-entra-rt","expires_in":3599}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let (at, rt, exp) = exchange_token_endpoint(
            &format!("http://{}/token", addr),
            &[("grant_type", "refresh_token"), ("refresh_token", "old")],
        )
        .await
        .expect("token exchange should succeed");
        assert_eq!(at, "mock-entra-at");
        assert_eq!(rt.as_deref(), Some("mock-entra-rt"));
        assert_eq!(exp, 3599);
        srv.await.unwrap();
    }
}
