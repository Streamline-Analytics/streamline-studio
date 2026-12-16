//! Native pure-Rust AWS IAM Identity Center (AWS SSO) OIDC Device Authorization flow.
//! Requires ZERO `aws` CLI binary and ZERO `~/.aws` filesystem access — 100% Mac App Store
//! App Sandbox compatible.
//!
//! Flow:
//! 1. `POST https://oidc.<sso_region>.amazonaws.com/client/register`
//! 2. `POST https://oidc.<sso_region>.amazonaws.com/device_authorization` -> open `verificationUriComplete` in browser
//! 3. Poll `POST https://oidc.<sso_region>.amazonaws.com/token` until user approves
//! 4. `GET https://portal.sso.<sso_region>.amazonaws.com/federation/credentials` -> short-lived STS credentials

use crate::store;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct AwsRoleCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: String,
    pub expires_at: Instant,
}

static ROLE_CRED_CACHE: Lazy<Mutex<HashMap<String, AwsRoleCredentials>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub const TAG_AWS_SSO_TOKEN: &str = "aws_sso_access_token";

pub fn clear_cached_credentials(profile_id: &str) {
    if let Ok(mut map) = ROLE_CRED_CACHE.lock() {
        map.remove(profile_id);
    }
}

fn validate_aws_region(region: &str) -> Result<String, String> {
    let r = region.trim();
    if r.is_empty()
        || r.len() > 32
        || !r
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(format!("Invalid AWS SSO region '{}'.", region));
    }
    Ok(r.to_string())
}

fn validate_start_url(start_url: &str) -> Result<String, String> {
    let raw = start_url.trim();
    let parsed = url::Url::parse(raw)
        .map_err(|_| "AWS SSO Start URL must be a valid HTTPS URL (e.g. https://d-xxxx.awsapps.com/start).".to_string())?;
    if parsed.scheme() != "https" {
        return Err("AWS SSO Start URL must use HTTPS.".to_string());
    }
    Ok(parsed.as_str().to_string())
}

fn open_verified_browser_url(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|_| "Malformed AWS SSO verification URL".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Refusing to open non-HTTPS AWS SSO verification URL.".to_string());
    }
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(parsed.as_str()).spawn();
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("cmd")
        .args(["/C", "start", "", parsed.as_str()])
        .spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let status = std::process::Command::new("xdg-open").arg(parsed.as_str()).spawn();

    status
        .map(|_| ())
        .map_err(|e| format!("Failed opening browser for AWS SSO sign-in: {}", e))
}

fn fetch_role_credentials_blocking(
    client: &reqwest::blocking::Client,
    portal_base: &str,
    sso_access_token: &str,
    account_id: &str,
    role_name: &str,
) -> Result<AwsRoleCredentials, String> {
    let mut url = url::Url::parse(&format!("{}/federation/credentials", portal_base))
        .map_err(|e| format!("Invalid AWS SSO portal URL: {}", e))?;
    url.query_pairs_mut()
        .append_pair("account_id", account_id.trim())
        .append_pair("role_name", role_name.trim());

    let resp = client
        .get(url)
        .header("x-amz-sso_bearer_token", sso_access_token)
        .send()
        .map_err(|e| format!("AWS SSO GetRoleCredentials failed: {}", e))?;

    let status = resp.status();
    let val: Value = resp
        .json()
        .map_err(|e| format!("Invalid AWS SSO credentials JSON (HTTP {}): {}", status, e))?;
    if !status.is_success() {
        let msg = val
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("SSO token expired or role access denied");
        return Err(format!("AWS SSO HTTP {}: {}", status.as_u16(), msg));
    }

    let rc = val
        .get("roleCredentials")
        .ok_or_else(|| "AWS SSO response missing roleCredentials".to_string())?;
    let ak = rc
        .get("accessKeyId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing accessKeyId".to_string())?
        .to_string();
    let sk = rc
        .get("secretAccessKey")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing secretAccessKey".to_string())?
        .to_string();
    let st = rc
        .get("sessionToken")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing sessionToken".to_string())?
        .to_string();

    // Expiration is epoch ms; compute conservative local TTL
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let exp_ms = rc.get("expiration").and_then(|v| v.as_i64()).unwrap_or(now_ms + 3_300_000);
    let ttl_secs = ((exp_ms - now_ms) / 1000).saturating_sub(120).max(60) as u64;

    Ok(AwsRoleCredentials {
        access_key_id: ak,
        secret_access_key: sk,
        session_token: st,
        expires_at: Instant::now() + Duration::from_secs(ttl_secs),
    })
}

/// Performs interactive AWS IAM Identity Center OIDC device auth in the user's browser,
/// saves the SSO access token in OS Keychain, and exchanges it for role credentials.
pub fn interactive_sign_in(
    profile_id: &str,
    sso_start_url: &str,
    sso_region: &str,
    account_id: &str,
    role_name: &str,
) -> Result<AwsRoleCredentials, String> {
    let start_url = validate_start_url(sso_start_url)?;
    let region = validate_aws_region(sso_region)?;
    if account_id.trim().is_empty() || role_name.trim().is_empty() {
        return Err("AWS Account ID and SSO Role Name are required for Native AWS SSO.".into());
    }

    let oidc_base = format!("https://oidc.{}.amazonaws.com", region);
    let portal_base = format!("https://portal.sso.{}.amazonaws.com", region);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    // 1. Register ephemeral public OIDC client
    let reg_resp = client
        .post(format!("{}/client/register", oidc_base))
        .json(&json!({
            "clientName": "Streamline Studio",
            "clientType": "public"
        }))
        .send()
        .map_err(|e| format!("AWS SSO RegisterClient failed: {}", e))?;
    let reg_val: Value = reg_resp
        .json()
        .map_err(|e| format!("Invalid RegisterClient JSON: {}", e))?;
    let client_id = reg_val
        .get("clientId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "RegisterClient missing clientId".to_string())?
        .to_string();
    let client_secret = reg_val
        .get("clientSecret")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "RegisterClient missing clientSecret".to_string())?
        .to_string();

    // 2. Start device authorization
    let dev_resp = client
        .post(format!("{}/device_authorization", oidc_base))
        .json(&json!({
            "clientId": client_id,
            "clientSecret": client_secret,
            "startUrl": start_url
        }))
        .send()
        .map_err(|e| format!("AWS SSO StartDeviceAuthorization failed: {}", e))?;
    let dev_val: Value = dev_resp
        .json()
        .map_err(|e| format!("Invalid StartDeviceAuthorization JSON: {}", e))?;
    let device_code = dev_val
        .get("deviceCode")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "StartDeviceAuthorization missing deviceCode".to_string())?
        .to_string();
    let verify_url = dev_val
        .get("verificationUriComplete")
        .or_else(|| dev_val.get("verificationUri"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "StartDeviceAuthorization missing verificationUri".to_string())?;
    let interval = dev_val.get("interval").and_then(|v| v.as_u64()).unwrap_or(2).max(1);

    open_verified_browser_url(verify_url)?;

    // 3. Poll CreateToken until user clicks Allow in browser (up to 3 minutes)
    let deadline = Instant::now() + Duration::from_secs(180);
    let sso_access_token = loop {
        if Instant::now() > deadline {
            return Err("AWS SSO browser sign-in timed out after 3 minutes.".into());
        }
        std::thread::sleep(Duration::from_secs(interval));
        let tok_resp = client
            .post(format!("{}/token", oidc_base))
            .json(&json!({
                "clientId": client_id,
                "clientSecret": client_secret,
                "grantType": "urn:ietf:params:oauth:grant-type:device_code",
                "deviceCode": device_code
            }))
            .send()
            .map_err(|e| format!("AWS SSO CreateToken poll failed: {}", e))?;
        let status = tok_resp.status();
        let tv: Value = tok_resp
            .json()
            .map_err(|e| format!("Invalid CreateToken JSON: {}", e))?;
        if status.is_success() {
            if let Some(at) = tv.get("accessToken").and_then(|v| v.as_str()) {
                break at.to_string();
            }
        }
        let err = tv.get("error").and_then(|v| v.as_str()).unwrap_or("");
        match err {
            "authorization_pending" | "slow_down" => continue,
            other => {
                let desc = tv
                    .get("error_description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(other);
                return Err(format!("AWS SSO sign-in failed: {}", desc));
            }
        }
    };

    if !profile_id.trim().is_empty() {
        store::store_secret(profile_id, TAG_AWS_SSO_TOKEN, &sso_access_token);
    }

    let creds = fetch_role_credentials_blocking(
        &client,
        &portal_base,
        &sso_access_token,
        account_id,
        role_name,
    )?;

    if !profile_id.trim().is_empty() {
        if let Ok(mut map) = ROLE_CRED_CACHE.lock() {
            map.insert(profile_id.to_string(), creds.clone());
        }
    }
    Ok(creds)
}

/// Obtain valid AWS STS credentials for this connection:
/// 1. In-memory cached STS role credentials if fresh
/// 2. Silent `GetRoleCredentials` using the connection's Keychain SSO access token
/// 3. Interactive browser OIDC device flow if SSO token is missing or expired
pub fn get_role_credentials(
    profile_id: &str,
    sso_start_url: &str,
    sso_region: &str,
    account_id: &str,
    role_name: &str,
) -> Result<AwsRoleCredentials, String> {
    if !profile_id.trim().is_empty() {
        if let Ok(map) = ROLE_CRED_CACHE.lock() {
            if let Some(c) = map.get(profile_id) {
                if Instant::now() < c.expires_at {
                    return Ok(c.clone());
                }
            }
        }
    }

    let region = validate_aws_region(sso_region)?;
    let portal_base = format!("https://portal.sso.{}.amazonaws.com", region);
    if !profile_id.trim().is_empty() {
        if let Some(saved_tok) = store::load_secret(profile_id, TAG_AWS_SSO_TOKEN) {
            if !saved_tok.trim().is_empty() {
                if let Ok(client) = reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .build()
                {
                    if let Ok(creds) = fetch_role_credentials_blocking(
                        &client,
                        &portal_base,
                        &saved_tok,
                        account_id,
                        role_name,
                    ) {
                        if let Ok(mut map) = ROLE_CRED_CACHE.lock() {
                            map.insert(profile_id.to_string(), creds.clone());
                        }
                        return Ok(creds);
                    }
                }
            }
        }
    }

    interactive_sign_in(profile_id, sso_start_url, sso_region, account_id, role_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn validates_aws_sso_inputs_strictly() {
        assert!(validate_aws_region("ap-southeast-2").is_ok());
        assert!(validate_aws_region("../evil").is_err());
        assert!(validate_start_url("https://d-1234567890.awsapps.com/start").is_ok());
        assert!(validate_start_url("http://d-1234567890.awsapps.com/start").is_err());
        assert!(open_verified_browser_url("file:///etc/passwd").is_err());
    }

    #[test]
    fn mock_aws_sso_get_role_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf);
            let body = r#"{"roleCredentials":{"accessKeyId":"ASIAEXAMPLE","secretAccessKey":"SECRETEXAMPLE","sessionToken":"TOKENEXAMPLE","expiration":4102444800000}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).unwrap();
        });

        let client = reqwest::blocking::Client::new();
        let creds = fetch_role_credentials_blocking(
            &client,
            &format!("http://{}", addr),
            "mock-sso-bearer",
            "123456789012",
            "AnalyticsReadOnly",
        )
        .expect("should parse STS role credentials");
        assert_eq!(creds.access_key_id, "ASIAEXAMPLE");
        assert_eq!(creds.secret_access_key, "SECRETEXAMPLE");
        assert_eq!(creds.session_token, "TOKENEXAMPLE");
        srv.join().unwrap();
    }
}
