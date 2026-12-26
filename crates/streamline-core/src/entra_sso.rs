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
pub const SCOPE_FABRIC: &str = "https://api.fabric.microsoft.com/.default offline_access";
pub const TAG_SQL: &str = "entra_refresh_sql";
pub const TAG_DATABRICKS: &str = "entra_refresh_databricks";
pub const TAG_POWERBI: &str = "entra_refresh_powerbi_v2";
pub const TAG_FABRIC: &str = "entra_refresh_fabric";
const TAG_STORAGE: &str = "onelake_storage_access";

fn client_id_for_tag(resource_tag: &str) -> &'static str {
    if resource_tag == TAG_POWERBI {
        ENTRA_POWERBI_CLIENT_ID
    } else {
        ENTRA_PUBLIC_CLIENT_ID
    }
}

static ACCESS_TOKEN_CACHE: Lazy<Mutex<HashMap<(String, String), (String, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Single-flight lock so concurrent workspace scans (e.g. 11 workspaces in a folder)
/// never launch parallel interactive browser sign-ins or Keychain storms.
static INTERACTIVE_SSO_LOCK: Lazy<tokio::sync::Mutex<()>> =
    Lazy::new(|| tokio::sync::Mutex::new(()));

/// Decode non-sensitive identity claims (`tid` tenant GUID and `upn`/`preferred_username`)
/// from an Entra ID JWT access token payload so bulk-discovered workspaces can be stamped
/// with their exact tenant & user identity and share a single cryptographically isolated session.
pub fn extract_jwt_identity(access_token: &str) -> (Option<String>, Option<String>) {
    let mut parts = access_token.split('.');
    let _header = match parts.next() {
        Some(h) if !h.is_empty() => h,
        _ => return (None, None),
    };
    let payload_b64 = match parts.next() {
        Some(p) if !p.is_empty() => p,
        _ => return (None, None),
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(payload_b64) else {
        return (None, None);
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return (None, None);
    };
    let tid = val
        .get("tid")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && normalize_tenant(s).is_ok())
        .map(|s| s.to_string());
    let upn = val
        .get("upn")
        .or_else(|| val.get("preferred_username"))
        .or_else(|| val.get("unique_name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(|s| s.to_string());
    (tid, upn)
}

/// Compute the shared storage/cache identity key for an Entra ID connection.
/// - Connections sharing an explicit tenant_id (non-"organizations") share 1 token & 1 Keychain item
///   scoped to `(tenant_id, login_hint)`.
/// - Connections without a specific tenant_id that live inside a Connection Folder (`group`) share
///   1 token & 1 Keychain item scoped to `(group, login_hint)` so B2B guest accounts in separate
///   client folders remain strictly isolated.
/// - Standalone connections with an explicit login_hint share `(organizations, login_hint)`.
/// - Standalone connections without folder/tenant/login_hint fall back to per-profile isolation.
pub fn shared_identity_key(
    profile_id: &str,
    group: &str,
    tenant_id: &str,
    login_hint: &str,
) -> String {
    let t = tenant_id.trim();
    let has_specific_tenant = !t.is_empty() && !t.eq_ignore_ascii_case("organizations");
    let hint = login_hint.trim().to_ascii_lowercase();
    if has_specific_tenant {
        return format!("entra_id:{}:{}", t.to_ascii_lowercase(), hint);
    }
    let grp = group.trim().to_ascii_lowercase();
    if !grp.is_empty() {
        return if hint.is_empty() {
            format!("entra_grp:{}", grp)
        } else {
            format!("entra_grp:{}:{}", grp, hint)
        };
    }
    if !hint.is_empty() {
        return format!("entra_id:organizations:{}", hint);
    }
    let pid = profile_id.trim();
    if pid.is_empty() {
        "__ephemeral__".to_string()
    } else {
        pid.to_string()
    }
}

pub fn clear_cached_token(profile_id: &str) {
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        map.retain(|(id, _), _| id != profile_id);
    }
}

pub fn clear_cached_token_for_group(
    profile_id: &str,
    group: &str,
    tenant_id: &str,
    login_hint: &str,
    resource_tag: &str,
) {
    let shared = shared_identity_key(profile_id, group, tenant_id, login_hint);
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        map.retain(|(id, tag), _| {
            let affected = tag == resource_tag || (tag == TAG_STORAGE && matches!(resource_tag, TAG_SQL | TAG_FABRIC));
            !(affected && (id == profile_id || id == &shared))
        });
    }
}

/// Evict BOTH in-memory access tokens AND OS Keychain refresh tokens for a specific `resource_tag`
/// (used on explicit "Entra SSO" account-switch login so the old account can never resurrect).
pub fn clear_tokens_and_keychain_for_group(
    profile_id: &str,
    group: &str,
    tenant_id: &str,
    login_hint: &str,
    resource_tag: &str,
) -> Result<(), String> {
    let shared = shared_identity_key(profile_id, group, tenant_id, login_hint);
    clear_cached_token_for_group(profile_id, group, tenant_id, login_hint, resource_tag);
    if shared != "__ephemeral__" {
        store::delete_secret_field(&shared, resource_tag)?;
    }
    let pid = profile_id.trim();
    if !pid.is_empty() && pid != shared {
        store::delete_secret_field(pid, resource_tag)?;
    }
    Ok(())
}

fn cache_key(identity_key: &str, resource_tag: &str) -> (String, String) {
    let id = if identity_key.trim().is_empty() {
        "__ephemeral__".to_string()
    } else {
        identity_key.trim().to_string()
    };
    (id, resource_tag.to_string())
}

fn lookup_cached_token(
    profile_id: &str,
    shared_key: &str,
    resource_tag: &str,
) -> Option<String> {
    if shared_key == "__ephemeral__" {
        return None;
    }
    let now = Instant::now();
    if let Ok(map) = ACCESS_TOKEN_CACHE.lock() {
        if let Some((tok, exp)) = map.get(&cache_key(shared_key, resource_tag)) {
            if now < *exp {
                return Some(tok.clone());
            }
        }
        if !profile_id.trim().is_empty() && profile_id.trim() != shared_key {
            if let Some((tok, exp)) = map.get(&cache_key(profile_id, resource_tag)) {
                if now < *exp {
                    return Some(tok.clone());
                }
            }
        }
    }
    None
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
    interactive_sign_in_for_group(
        profile_id,
        "",
        tenant_id,
        login_hint,
        scope,
        resource_tag,
        force_account_picker,
    )
    .await
}

/// Interactive Microsoft Entra ID Browser SSO flow with shared Folder / Tenant identity storage.
pub async fn interactive_sign_in_for_group(
    profile_id: &str,
    group: &str,
    tenant_id: &str,
    login_hint: &str,
    scope: &str,
    resource_tag: &str,
    force_account_picker: bool,
) -> Result<String, String> {
    let _sso_guard = INTERACTIVE_SSO_LOCK.lock().await;
    interactive_sign_in_locked(
        profile_id,
        group,
        tenant_id,
        login_hint,
        scope,
        resource_tag,
        force_account_picker,
    )
    .await
}

async fn interactive_sign_in_locked(
    profile_id: &str,
    group: &str,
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
    // Loop to ignore spurious browser requests (e.g. `/favicon.ico`, `/apple-touch-icon.png`,
    // 0-byte speculative preconnects) with a per-connection read timeout so `INTERACTIVE_SSO_LOCK`
    // can never deadlock.
    let deadline = Instant::now() + Duration::from_secs(180);
    let (mut sock, raw_req) = loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "Microsoft Entra ID browser sign-in timed out after 3 minutes.".to_string())?;
        let (mut s, _) = tokio::time::timeout(remaining, listener.accept())
            .await
            .map_err(|_| "Microsoft Entra ID browser sign-in timed out after 3 minutes.".to_string())?
            .map_err(|e| format!("SSO callback accept failed: {}", e))?;

        let read_budget = remaining.min(Duration::from_secs(10));
        let mut buf = vec![0u8; 32 * 1024];
        let n = match tokio::time::timeout(read_budget, s.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => continue,
        };
        let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
        let first_line = req_str.lines().next().unwrap_or("");
        let method_peek = first_line.split_whitespace().next().unwrap_or("");
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");
        let is_oauth_callback = method_peek.eq_ignore_ascii_case("POST")
            || target.contains("code=")
            || target.contains("error=")
            || target.contains("state=");
        if !is_oauth_callback {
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

    // Check the account chosen in the browser before replacing any saved token.
    if !matches_model_login(profile_id, resource_tag, &tenant, login_hint, &access_token) {
        return Err("Power BI signed in to a different account or tenant. Sign in again with the account you used to open Fabric.".into());
    }
    let shared_key = shared_identity_key(profile_id, group, &tenant, login_hint);
    save_tokens_for_identity(
        profile_id,
        &shared_key,
        resource_tag,
        &access_token,
        refresh_token.as_deref(),
        expires_in,
    )?;

    Ok(access_token)
}

fn persist_single_identity_token(
    identity_key: &str,
    resource_tag: &str,
    access_token: &str,
    refresh_token: Option<&str>,
    exp_at: Instant,
) -> Result<(), String> {
    if identity_key == "__ephemeral__" || identity_key.trim().is_empty() {
        return Ok(());
    }
    if let Some(rt) = refresh_token {
        store::store_secret(identity_key, resource_tag, rt)?;
    }
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        map.insert(cache_key(identity_key, resource_tag), (access_token.to_string(), exp_at));
    }
    Ok(())
}

fn save_tokens_for_identity(
    profile_id: &str,
    shared_key: &str,
    resource_tag: &str,
    access_token: &str,
    refresh_token: Option<&str>,
    expires_in: u64,
) -> Result<(), String> {
    let ttl = expires_in.saturating_sub(120).max(60);
    let exp_at = Instant::now() + Duration::from_secs(ttl);

    // 1. Store strictly under `shared_key` (never "__ephemeral__" and never a duplicate shadow
    // entry under `profile_id`, so evicting `shared_key` on account switch immediately evicts all workspaces).
    if shared_key != "__ephemeral__" {
        persist_single_identity_token(shared_key, resource_tag, access_token, refresh_token, exp_at)?;
        let pid = profile_id.trim();
        if !pid.is_empty() && pid != shared_key {
            if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
                map.remove(&cache_key(pid, resource_tag));
            }
            // A normal group refresh should never probe a legacy per-profile
            // credential. Retire it after successfully migrating a cached value.
            if store::cached_secret(pid, resource_tag).is_some() {
                store::delete_secret_field(pid, resource_tag)?;
            }
        }
    }

    // Unsaved workspace discovery has no persistent profile of its own. A
    // normal refresh, by contrast, must only rotate the existing item. Writing
    // a second copy under a derived account can trigger a second Keychain prompt.
    if shared_key == "__ephemeral__" {
        let (Some(jwt_tid), jwt_upn) = extract_jwt_identity(access_token) else {
            return Ok(());
        };
        let jwt_key = shared_identity_key("", "", &jwt_tid, jwt_upn.as_deref().unwrap_or(""));
        if jwt_key != shared_key && jwt_key != "__ephemeral__" {
            persist_single_identity_token(&jwt_key, resource_tag, access_token, refresh_token, exp_at)?;
        }
    }
    Ok(())
}

// Use identity claims only to check routing. The Microsoft services still
// validate their own tokens. Never include account identifiers in errors.
fn same_session_account(primary: &str, secondary: &str) -> bool {
    let (Some(a), Some(x)) = extract_jwt_identity(primary) else { return false };
    let (Some(b), Some(y)) = extract_jwt_identity(secondary) else { return false };
    a.eq_ignore_ascii_case(&b) && x.eq_ignore_ascii_case(&y)
}

/// Model targets created from an Entra-authenticated Fabric inventory have
/// an exact tenant and sign-in. A browser cookie or old per-folder session
/// must not silently change either when switching to the Power BI audience.
fn matches_model_login(
    profile_id: &str,
    tag: &str,
    tenant: &str,
    user: &str,
    token: &str,
) -> bool {
    if tag != TAG_POWERBI || !profile_id.contains(":model:")
        || uuid::Uuid::parse_str(tenant).is_err() || user.trim().is_empty()
    {
        return true;
    }
    let (Some(tid), Some(upn)) = extract_jwt_identity(token) else { return false };
    tid.eq_ignore_ascii_case(tenant) && upn.eq_ignore_ascii_case(user.trim())
}

pub(crate) fn session_powerbi_token(profile: &crate::models::ConnectionProfile) -> Option<String> {
    let tenant = normalize_tenant(&profile.tenant_id).ok()?;
    let shared = shared_identity_key(&profile.id, &profile.group, &tenant, &profile.username);
    lookup_cached_token(&profile.id, &shared, TAG_POWERBI)
}

/// Silent Fabric discovery is optional. Use only the primary session already
/// opened by this profile and mint a token for the proper Fabric audience with
/// the same client. No browser, credential reads or writes on this path.
pub(crate) async fn session_fabric_token(
    profile: &crate::models::ConnectionProfile,
) -> Option<String> {
    let primary_tag = match profile.engine {
        crate::models::EngineKind::Fabric => TAG_SQL,
        crate::models::EngineKind::PowerBi => TAG_POWERBI,
        _ => return None,
    };
    let tenant = normalize_tenant(&profile.tenant_id).ok()?;
    let shared = shared_identity_key(&profile.id, &profile.group, &tenant, &profile.username);
    if shared == "__ephemeral__" || crate::headless_azure::enabled() {
        return None;
    }
    let _guard = INTERACTIVE_SSO_LOCK.lock().await;
    let primary = lookup_cached_token(&profile.id, &shared, primary_tag)?;
    if let Some(fabric) = lookup_cached_token(&profile.id, &shared, TAG_FABRIC) {
        if same_session_account(&primary, &fabric) {
            return Some(fabric);
        }
    }
    let (Some(tid), Some(_)) = extract_jwt_identity(&primary) else { return None };
    let tid = uuid::Uuid::parse_str(&tid).ok()?.to_string();
    let refresh = store::cached_secret(&shared, primary_tag)?;
    let (access, _, lifetime) = refresh_with_token(
        &tid, client_id_for_tag(primary_tag), "https://api.fabric.microsoft.com/.default", &refresh,
    ).await.ok()?;
    if !same_session_account(&primary, &access) {
        return None;
    }
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        let expiry = Instant::now() + Duration::from_secs(lifetime.saturating_sub(120));
        map.insert(cache_key(&shared, TAG_FABRIC), (access.clone(), expiry));
    }
    Some(access)
}

/// Reject an explicit Fabric sign-in that belongs to a different active user.
pub(crate) fn check_fabric_account(
    profile: &crate::models::ConnectionProfile,
    token: &str,
) -> Result<(), String> {
    let tag = if profile.engine == crate::models::EngineKind::Fabric { TAG_SQL } else { TAG_POWERBI };
    let tenant = normalize_tenant(&profile.tenant_id)?;
    let shared = shared_identity_key(&profile.id, &profile.group, &tenant, &profile.username);
    let Some(primary) = lookup_cached_token(&profile.id, &shared, tag) else { return Ok(()) };
    let (a, x) = extract_jwt_identity(&primary);
    let (b, y) = extract_jwt_identity(token);
    if a.zip(b).is_some_and(|(a,b)| !a.eq_ignore_ascii_case(&b))
        || x.zip(y).is_some_and(|(x,y)| !x.eq_ignore_ascii_case(&y)) {
        clear_cached_token_for_group(&profile.id, &profile.group, &tenant, &profile.username, TAG_FABRIC);
        return Err("Fabric sign-in differs from the active connection. Sign in again with the same account and tenant.".into());
    }
    Ok(())
}

/// OpenLineage is optional. Only use the existing in-memory session for this
/// identity and public client. Never start browser SSO or another Keychain read.
pub(crate) async fn cached_session_storage_token(
    profile_id: &str,
    group: &str,
    tenant_id: &str,
    login_hint: &str,
) -> Result<String, String> {
    let tenant = normalize_tenant(tenant_id)?;
    let shared = shared_identity_key(profile_id, group, &tenant, login_hint);
    if crate::headless_azure::enabled() || shared == "__ephemeral__" {
        return Err("No active Entra session for OneLake.".into());
    }
    let _guard = INTERACTIVE_SSO_LOCK.lock().await;
    if let Some(token) = lookup_cached_token(profile_id, &shared, TAG_STORAGE) {
        return Ok(token);
    }
    let refresh = store::cached_secret(&shared, TAG_FABRIC)
        .or_else(|| store::cached_secret(&shared, TAG_SQL))
        .ok_or("OneLake requires an active Fabric or SQL session.")?;
    let (token, _, lifetime) = refresh_with_token(
        &tenant, ENTRA_PUBLIC_CLIENT_ID, "https://storage.azure.com/.default", &refresh,
    ).await.map_err(|_| "Could not obtain OneLake access with the current Fabric session.")?;
    if let Ok(mut map) = ACCESS_TOKEN_CACHE.lock() {
        let expiry = Instant::now() + Duration::from_secs(lifetime.saturating_sub(120));
        map.insert(cache_key(&shared, TAG_STORAGE), (token.clone(), expiry));
    }
    Ok(token)
}

/// Obtain a valid Entra ID access token for this connection (standalone / no folder group).
pub async fn get_access_token(
    profile_id: &str,
    tenant_id: &str,
    login_hint: &str,
    scope: &str,
    resource_tag: &str,
) -> Result<String, String> {
    get_access_token_for_group(profile_id, "", tenant_id, login_hint, scope, resource_tag).await
}

/// Obtain a valid Entra ID access token for a connection (with Folder / Tenant token sharing
/// and single-flight deduplication so bulk multi-workspace scans never pop N browser tabs
/// or N macOS Keychain prompts):
/// 1. Fast path: return in-memory cached token for `(shared_key | profile_id, resource_tag)`.
/// 2. Acquire single-flight lock and re-check in-memory cache (deduplicates concurrent scans).
/// 3. Silently refresh from ONE shared OS Keychain entry (`shared_key`), with legacy per-profile fallback.
/// 4. Launch interactive browser SSO (MFA) at most ONCE.
pub async fn get_access_token_for_group(
    profile_id: &str,
    group: &str,
    tenant_id: &str,
    login_hint: &str,
    scope: &str,
    resource_tag: &str,
) -> Result<String, String> {
    if crate::headless_azure::enabled() {
        return Err("Browser SSO disabled in --headless-azure mode. Select a saved Microsoft connection.".into());
    }
    let tenant = normalize_tenant(tenant_id)?;
    let shared_key = shared_identity_key(profile_id, group, &tenant, login_hint);
    let matches_login = |token: &str| {
        matches_model_login(profile_id, resource_tag, &tenant, login_hint, token)
    };

    // 1. Lock-free fast path
    if let Some(tok) = lookup_cached_token(profile_id, &shared_key, resource_tag)
        .filter(|tok| matches_login(tok))
    {
        return Ok(tok);
    }

    // 2. Single-flight lock prevents N parallel workspace tasks from spawning N browser tabs / Keychain prompts
    let _sso_guard = INTERACTIVE_SSO_LOCK.lock().await;

    // Re-check cache after acquiring lock (task #1 likely already populated it!)
    let mut wrong_account = false;
    if let Some(tok) = lookup_cached_token(profile_id, &shared_key, resource_tag) {
        if matches_login(&tok) {
            return Ok(tok);
        }
        wrong_account = true;
    }

    // 3. Attempt silent refresh from ONE shared OS Keychain entry (with legacy per-profile fallback)
    let client_id = client_id_for_tag(resource_tag);
    let mut candidate_keys: Vec<&str> = Vec::new();
    if shared_key != "__ephemeral__" {
        candidate_keys.push(&shared_key);
    }
    let pid_trimmed = profile_id.trim();
    // Ephemeral Fabric models never owned a legacy per-profile credential.
    if !pid_trimmed.is_empty() && pid_trimmed != shared_key && !pid_trimmed.contains(":model:") {
        candidate_keys.push(pid_trimmed);
    }

    for key_id in candidate_keys {
        if let Some(rt) = store::try_load_secret(key_id, resource_tag)? {
            if !rt.trim().is_empty() {
                if let Ok((at, new_rt, exp)) = refresh_with_token(&tenant, client_id, scope, &rt).await {
                    if !matches_login(&at) {
                        wrong_account = true;
                        continue;
                    }
                    save_tokens_for_identity(
                        profile_id,
                        &shared_key,
                        resource_tag,
                        &at,
                        new_rt.as_deref().or(Some(&rt)),
                        exp,
                    )?;
                    return Ok(at);
                }
            }
        }
    }

    // 4. Interactive browser SSO (already holding _sso_guard!).
    // For ephemeral workspace discovery (`shared_key == "__ephemeral__"`), prompt account picker
    // so users discovering a second client tenant aren't silently logged into Client A's browser cookie.
    let force_picker = shared_key == "__ephemeral__" || wrong_account;
    interactive_sign_in_locked(
        profile_id,
        group,
        &tenant,
        login_hint,
        scope,
        resource_tag,
        force_picker,
    )
    .await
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
    fn shared_identity_key_groups_same_folder_and_isolates_clients() {
        // Two workspaces in the same client folder share 1 identity key
        let a = shared_identity_key("ws-1", "Contoso Prod", "", "");
        let b = shared_identity_key("ws-2", "contoso prod", "", "");
        assert_eq!(a, b);
        assert_eq!(a, "entra_grp:contoso prod");

        // Different client folders remain strictly isolated
        let c = shared_identity_key("ws-3", "Fabrikam Prod", "", "");
        assert_ne!(a, c);

        // Explicit tenant or login_hint shares across folders for that exact tenant/account
        let t1 = shared_identity_key("ws-1", "Folder A", "contoso.onmicrosoft.com", "alice@contoso.com");
        let t2 = shared_identity_key("ws-2", "Folder B", "CONTOSO.ONMICROSOFT.COM", "ALICE@CONTOSO.COM");
        assert_eq!(t1, t2);
        assert_eq!(t1, "entra_id:contoso.onmicrosoft.com:alice@contoso.com");

        // B2B guest emails in distinct client folders without explicit tenant_id stay isolated!
        let g1 = shared_identity_key("ws-1", "Client A", "", "consultant@example.com");
        let g2 = shared_identity_key("ws-2", "Client B", "", "consultant@example.com");
        assert_ne!(g1, g2);
        assert_eq!(g1, "entra_grp:client a:consultant@example.com");

        // Standalone connections without folder/tenant/login_hint remain per-profile isolated
        let s1 = shared_identity_key("ws-1", "", "", "");
        let s2 = shared_identity_key("ws-2", "", "", "");
        assert_ne!(s1, s2);
    }

    #[test]
    fn extract_jwt_identity_parses_tid_and_upn() {
        let hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(
            br#"{"tid":"11111111-2222-3333-4444-555555555555","upn":"alice@contoso.com"}"#,
        );
        let jwt = format!("{}.{}.sig", hdr, payload);
        let (tid, upn) = extract_jwt_identity(&jwt);
        assert_eq!(tid.as_deref(), Some("11111111-2222-3333-4444-555555555555"));
        assert_eq!(upn.as_deref(), Some("alice@contoso.com"));
        assert_eq!(extract_jwt_identity("not-a-jwt"), (None, None));
        let other_user = URL_SAFE_NO_PAD.encode(
            br#"{"tid":"11111111-2222-3333-4444-555555555555","upn":"other@example.invalid"}"#,
        );
        let other_tenant = URL_SAFE_NO_PAD.encode(
            br#"{"tid":"99999999-2222-3333-4444-555555555555","upn":"alice@contoso.com"}"#,
        );
        assert!(same_session_account(&jwt, &jwt));
        assert!(!same_session_account(&jwt, &format!("h.{other_user}.s")));
        assert!(!same_session_account(&jwt, &format!("h.{other_tenant}.s")));
        assert!(!same_session_account("opaque", "opaque"));
    }

    #[test]
    fn fabric_model_login_refuses_wrong_account_or_tenant_before_caching() {
        let tenant = uuid::Uuid::new_v4().to_string();
        let claims = serde_json::json!({"tid": tenant, "upn":"user@example.invalid"});
        let token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let model = "parent:model:workspace:dataset";
        let user = "USER@example.invalid";
        assert!(matches_model_login(model, TAG_POWERBI, &tenant, user, &token));
        assert!(!matches_model_login(model, TAG_POWERBI, &tenant, "other@example.invalid", &token));
        assert!(!matches_model_login(model, TAG_POWERBI, &uuid::Uuid::new_v4().to_string(), user, &token));
        assert!(!matches_model_login(model, TAG_POWERBI, &tenant, user, "opaque"));
        assert!(matches_model_login("saved", TAG_POWERBI, &tenant, user, "opaque"));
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
