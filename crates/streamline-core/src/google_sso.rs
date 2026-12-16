//! Pure-Rust Google Cloud OAuth2 (PKCE Browser SSO + Service Account RS256 JWT + gcloud CLI)
//! for Google BigQuery — 100% App Sandbox compatible with OS Keychain refresh token storage.

use crate::store;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use once_cell::sync::Lazy;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::PrivateKey;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BQ_SCOPE: &str = "https://www.googleapis.com/auth/bigquery https://www.googleapis.com/auth/cloud-platform.read-only";
const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

static GOOGLE_TOKEN_CACHE: Lazy<Mutex<HashMap<String, (String, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub fn clear_cached_token(connection_id: &str) {
    if let Ok(mut map) = GOOGLE_TOKEN_CACHE.lock() {
        map.remove(connection_id);
    }
}

fn generate_pkce() -> (String, String) {
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

#[derive(Debug, Deserialize)]
struct ServiceAccountKey {
    client_email: String,
    private_key: String,
    #[serde(default = "default_token_uri")]
    token_uri: String,
}

fn default_token_uri() -> String {
    GOOGLE_TOKEN_URL.to_string()
}

pub fn validate_google_token_uri(uri: &str) -> Result<(), String> {
    let parsed = url::Url::parse(uri.trim())
        .map_err(|e| format!("Invalid Google Service Account token_uri: {}", e))?;
    if parsed.scheme() != "https" {
        return Err("Service Account token_uri must use HTTPS.".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or("Service Account token_uri missing host.")?
        .to_ascii_lowercase();
    let allowed = host == "oauth2.googleapis.com"
        || host == "accounts.google.com"
        || host.ends_with(".googleapis.com");
    if !allowed {
        return Err(format!(
            "Refusing untrusted Service Account token_uri host '{}': must be a Google OAuth endpoint (*.googleapis.com or accounts.google.com).",
            host
        ));
    }
    Ok(())
}

pub fn build_service_account_jwt(sa_json: &str) -> Result<(String, String), String> {
    let sa: ServiceAccountKey = serde_json::from_str(sa_json)
        .map_err(|e| format!("Invalid Google Service Account JSON: {}", e))?;
    validate_google_token_uri(&sa.token_uri)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();

    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = json!({
        "iss": sa.client_email,
        "scope": BQ_SCOPE,
        "aud": sa.token_uri,
        "iat": now,
        "exp": now + 3600
    });
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signing_input = format!("{}.{}", header, payload);

    let private_key = PrivateKey::from_pkcs8_pem(&sa.private_key)
        .map_err(|e| format!("Failed parsing Service Account private key PEM: {}", e))?;
    let signing_key = SigningKey::<Sha256>::new(private_key);
    let sig = signing_key.sign(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
    Ok((format!("{}.{}", signing_input, sig_b64), sa.token_uri))
}

pub async fn get_service_account_token(
    connection_id: &str,
    sa_json: &str,
) -> Result<String, String> {
    if let Ok(map) = GOOGLE_TOKEN_CACHE.lock() {
        if let Some((tok, exp)) = map.get(connection_id) {
            if Instant::now() < *exp {
                return Ok(tok.clone());
            }
        }
    }
    let (jwt, token_uri) = build_service_account_jwt(sa_json)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(&token_uri)
        .form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", jwt.as_str()),
        ])
        .send()
        .await
        .map_err(|e| format!("Google token request failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Google token parse failed: {}", e))?;
    if !status.is_success() {
        return Err(format!("Google Service Account auth failed ({}): {}", status, body));
    }
    let token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("Google token response missing access_token")?
        .to_string();
    let expires_in = body.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3500);
    if let Ok(mut map) = GOOGLE_TOKEN_CACHE.lock() {
        map.insert(
            connection_id.to_string(),
            (token.clone(), Instant::now() + Duration::from_secs(expires_in.saturating_sub(120))),
        );
    }
    Ok(token)
}

pub fn interactive_google_sso_login(
    connection_id: &str,
    client_id: &str,
    client_secret: &str,
) -> Result<String, String> {
    let cid = client_id.trim();
    if cid.is_empty() {
        return Err(
            "Enter a Google OAuth Desktop Client ID (from Google Cloud Console -> APIs & Services -> Credentials) to use Browser SSO, or switch to Service Account JSON / gcloud CLI."
                .to_string(),
        );
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed binding loopback callback: {}", e))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{}/callback", port);
    let (verifier, challenge) = generate_pkce();
    let state = uuid::Uuid::new_v4().simple().to_string();

    let mut auth_url = url::Url::parse(GOOGLE_AUTH_URL).map_err(|e| e.to_string())?;
    auth_url
        .query_pairs_mut()
        .append_pair("client_id", cid)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", BQ_SCOPE)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("state", &state);

    open_browser(auth_url.as_str())?;

    listener
        .set_nonblocking(true)
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("Google OAuth sign-in timed out after 3 minutes.".to_string());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("OAuth loopback wait failed: {}", e)),
        }
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let req_str = String::from_utf8_lossy(&buf[..n]);
    let first_line = req_str.lines().next().unwrap_or("");
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
    let parsed = url::Url::parse(&format!("http://127.0.0.1{}", path)).map_err(|e| e.to_string())?;

    let mut code = None;
    let mut ret_state = None;
    let mut err_param = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.to_string()),
            "state" => ret_state = Some(v.to_string()),
            "error" => err_param = Some(v.to_string()),
            _ => {}
        }
    }

    let html = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n<html><body style='font-family:sans-serif;padding:40px;text-align:center'><h2>Signed in to Google BigQuery</h2><p>You can close this tab and return to Streamline Studio.</p></body></html>";
    let _ = stream.write_all(html.as_bytes());
    let _ = stream.flush();

    if let Some(err) = err_param {
        return Err(format!("Google OAuth error: {}", err));
    }
    if ret_state.as_deref() != Some(state.as_str()) {
        return Err("Google OAuth state mismatch.".to_string());
    }
    let code = code.ok_or("Google OAuth callback missing authorization code")?;

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;

    let mut params = vec![
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("client_id", cid),
        ("code_verifier", verifier.as_str()),
    ];
    if !client_secret.trim().is_empty() {
        params.push(("client_secret", client_secret.trim()));
    }

    let resp = client
        .post(GOOGLE_TOKEN_URL)
        .form(&params)
        .send()
        .map_err(|e| format!("Google token exchange failed: {}", e))?;
    let status = resp.status();
    let body: Value = resp.json().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("Google OAuth exchange failed ({}): {}", status, body));
    }

    let access_token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or("Google OAuth response missing access_token")?
        .to_string();
    let expires_in = body.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3500);
    if let Some(rt) = body.get("refresh_token").and_then(|v| v.as_str()) {
        store::store_secret(connection_id, "google_refresh_token", rt);
    }
    if let Ok(mut map) = GOOGLE_TOKEN_CACHE.lock() {
        map.insert(
            connection_id.to_string(),
            (
                access_token.clone(),
                Instant::now() + Duration::from_secs(expires_in.saturating_sub(120)),
            ),
        );
    }
    Ok(access_token)
}

pub async fn get_google_sso_token(
    connection_id: &str,
    client_id: &str,
    client_secret: &str,
) -> Result<String, String> {
    if let Ok(map) = GOOGLE_TOKEN_CACHE.lock() {
        if let Some((tok, exp)) = map.get(connection_id) {
            if Instant::now() < *exp {
                return Ok(tok.clone());
            }
        }
    }
    if let Some(refresh_token) = store::load_secret(connection_id, "google_refresh_token") {
        if !refresh_token.is_empty() && !client_id.trim().is_empty() {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(|e| e.to_string())?;
            let mut params = vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token.as_str()),
                ("client_id", client_id.trim()),
            ];
            if !client_secret.trim().is_empty() {
                params.push(("client_secret", client_secret.trim()));
            }
            if let Ok(resp) = client.post(GOOGLE_TOKEN_URL).form(&params).send().await {
                if resp.status().is_success() {
                    if let Ok(body) = resp.json::<Value>().await {
                        if let Some(tok) = body.get("access_token").and_then(|v| v.as_str()) {
                            let exp = body.get("expires_in").and_then(|v| v.as_u64()).unwrap_or(3500);
                            if let Ok(mut map) = GOOGLE_TOKEN_CACHE.lock() {
                                map.insert(
                                    connection_id.to_string(),
                                    (tok.to_string(), Instant::now() + Duration::from_secs(exp.saturating_sub(120))),
                                );
                            }
                            return Ok(tok.to_string());
                        }
                    }
                }
            }
        }
    }
    let cid = connection_id.to_string();
    let cl_id = client_id.to_string();
    let cl_sec = client_secret.to_string();
    tokio::task::spawn_blocking(move || interactive_google_sso_login(&cid, &cl_id, &cl_sec))
        .await
        .map_err(|e| format!("Google SSO task failed: {}", e))?
}

pub fn fetch_gcloud_cli_token() -> Result<String, String> {
    let candidates = [
        "gcloud",
        "/opt/homebrew/bin/gcloud",
        "/usr/local/bin/gcloud",
        "/usr/bin/gcloud",
    ];
    let mut last_err = String::new();
    for bin in candidates {
        match std::process::Command::new(bin)
            .args(["auth", "application-default", "print-access-token"])
            .output()
        {
            Ok(out) if out.status.success() => {
                let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !tok.is_empty() {
                    return Ok(tok);
                }
            }
            Ok(out) => {
                last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                // Fallback to user `gcloud auth print-access-token`
                if let Ok(out2) = std::process::Command::new(bin)
                    .args(["auth", "print-access-token"])
                    .output()
                {
                    if out2.status.success() {
                        let tok = String::from_utf8_lossy(&out2.stdout).trim().to_string();
                        if !tok.is_empty() {
                            return Ok(tok);
                        }
                    }
                }
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(format!(
        "gcloud CLI token failed (run `gcloud auth application-default login`): {}",
        last_err
    ))
}

fn open_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(url).status();
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .status();
    #[cfg(target_os = "linux")]
    let status = std::process::Command::new("xdg-open").arg(url).status();
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => Err(format!("Could not open browser. Visit: {}", url)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_url_safe_base64() {
        let (v, c) = generate_pkce();
        assert_eq!(v.len(), 64);
        assert!(!c.contains('+') && !c.contains('/') && !c.contains('='));
    }

    #[test]
    fn token_uri_validator_blocks_ssrf_and_http() {
        assert!(validate_google_token_uri("https://oauth2.googleapis.com/token").is_ok());
        assert!(validate_google_token_uri("https://accounts.google.com/o/oauth2/token").is_ok());
        assert!(validate_google_token_uri("https://sts.googleapis.com/v1/token").is_ok());
        assert!(validate_google_token_uri("http://oauth2.googleapis.com/token").is_err());
        assert!(validate_google_token_uri("https://evil.example.com/oauth2.googleapis.com").is_err());
        assert!(validate_google_token_uri("https://169.254.169.254/latest/meta-data").is_err());
    }
}
