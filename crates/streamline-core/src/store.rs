//! Local persistence for saved connection profiles.
//! Non-secret connection metadata lives in `connections.json`; passwords, tokens, and
//! service account JSON keys are stored securely in the OS Keychain (macOS Keychain /
//! Windows Credential Manager / Linux Secret Service).
//!
//! Portable Mode (zero admin rights): If `STREAMLINE_DATA_DIR` is set OR a `portable.txt`
//! marker file exists beside the running executable, non-secret config files are stored in
//! `<exe_dir>/data/` instead of the OS application data directory.

use crate::models::ConnectionProfile;
use std::path::PathBuf;

const KEYRING_SERVICE: &str = "com.streamline-analytics.studio";

pub fn data_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("STREAMLINE_DATA_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("portable.txt").exists() {
                return dir.join("data");
            }
        }
    }
    let base = dirs::data_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("com.streamline-analytics.studio")
}

fn store_path() -> PathBuf {
    data_dir().join("connections.json")
}

fn secret_key(id: &str, field: &str) -> String {
    format!("{}:{}", id, field)
}

pub fn store_secret(id: &str, field: &str, value: &str) {
    let key = secret_key(id, field);
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
        if value.is_empty() {
            let _ = entry.delete_credential();
        } else {
            let _ = entry.set_password(value);
        }
    }
}

pub fn load_secret(id: &str, field: &str) -> Option<String> {
    let key = secret_key(id, field);
    keyring::Entry::new(KEYRING_SERVICE, &key)
        .ok()
        .and_then(|e| e.get_password().ok())
}

pub fn delete_secrets(id: &str) {
    for field in [
        "password",
        "access_token",
        "service_account_json",
        "google_client_secret",
        "google_refresh_token",
        "entra_refresh_sql",
        "entra_refresh_databricks",
        "aws_sso_access_token",
    ] {
        let key = secret_key(id, field);
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
            let _ = entry.delete_credential();
        }
    }
}

pub fn load_connections() -> Vec<ConnectionProfile> {
    let path = store_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut conns: Vec<ConnectionProfile> = serde_json::from_str(&text).unwrap_or_default();
    for c in &mut conns {
        if c.password.is_empty() {
            if let Some(pw) = load_secret(&c.id, "password") {
                c.password = pw;
            }
        }
        if c.access_token.is_empty() {
            if let Some(tok) = load_secret(&c.id, "access_token") {
                c.access_token = tok;
            }
        }
        if c.service_account_json.is_empty() {
            if let Some(sa) = load_secret(&c.id, "service_account_json") {
                c.service_account_json = sa;
            }
        }
        if c.google_client_secret.is_empty() {
            if let Some(cs) = load_secret(&c.id, "google_client_secret") {
                c.google_client_secret = cs;
            }
        }
    }
    conns
}

pub fn save_connections(conns: &[ConnectionProfile]) -> Result<(), String> {
    let path = store_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating config dir: {}", e))?;
    }

    // Store secrets in OS Keychain and write scrubbed metadata to connections.json
    let mut sanitized: Vec<ConnectionProfile> = Vec::with_capacity(conns.len());
    for c in conns {
        store_secret(&c.id, "password", &c.password);
        store_secret(&c.id, "access_token", &c.access_token);
        store_secret(&c.id, "service_account_json", &c.service_account_json);
        store_secret(&c.id, "google_client_secret", &c.google_client_secret);
        let mut clean = c.clone();
        clean.password = String::new();
        clean.access_token = String::new();
        clean.service_account_json = String::new();
        clean.google_client_secret = String::new();
        sanitized.push(clean);
    }

    let json = serde_json::to_string_pretty(&sanitized)
        .map_err(|e| format!("Failed serializing connections: {}", e))?;
    std::fs::write(&path, json).map_err(|e| format!("Failed writing connections.json: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keychain_store_load_delete_roundtrip() {
        let test_id = "unit-test-ephemeral-keychain-check";
        delete_secrets(test_id);
        let key = secret_key(test_id, "password");
        // Headless Linux CI runners without a D-Bus secret service daemon cannot unlock a keyring
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
            if entry.set_password("s3cr3t-pass-check").is_err() {
                return;
            }
            assert_eq!(
                load_secret(test_id, "password").as_deref(),
                Some("s3cr3t-pass-check")
            );
            delete_secrets(test_id);
            assert_eq!(load_secret(test_id, "password"), None);
        }
    }
}
