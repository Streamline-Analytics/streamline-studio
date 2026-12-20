//! Local persistence for saved connection profiles.
//! Non-secret connection metadata lives in `connections.json`; passwords, tokens, and
//! service account JSON keys are stored securely in the OS Keychain (macOS Keychain /
//! Windows Credential Manager / Linux Secret Service).
//!
//! Portable Mode (zero admin rights): If `STREAMLINE_DATA_DIR` is set OR a `portable.txt`
//! marker file exists beside the running executable, non-secret config files are stored in
//! `<exe_dir>/data/` instead of the OS application data directory.

use crate::models::{AuthMode, ConnectionProfile, SavedSnippet};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

const KEYRING_SERVICE: &str = "com.streamline-analytics.studio";

/// In-memory cache of OS Keychain lookups/writes (`"id:field" -> Option<String>`).
/// Prevents macOS Keychain from prompting repeatedly when loading/saving connections,
/// moving connections into folders, or scanning multiple workspaces in parallel.
static SECRET_CACHE: Lazy<Mutex<HashMap<String, Option<String>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// Process-wide lock protecting atomic read-modify-write of `connections.json`.
static CONNECTIONS_IO_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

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

pub fn delete_secret_field(id: &str, field: &str) {
    let key = secret_key(id, field);
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
        let _ = entry.delete_credential();
    }
    if let Ok(mut m) = SECRET_CACHE.lock() {
        m.insert(key, None);
    }
}

pub fn store_secret(id: &str, field: &str, value: &str) {
    let key = secret_key(id, field);
    if value.is_empty() {
        // Only skip delete_credential() when cache EXPLICITLY knows the key is absent (Some(None)).
        // If absent from cache (None), still delete from OS Keychain so explicit clears always persist.
        let known_absent = SECRET_CACHE
            .lock()
            .ok()
            .map(|m| matches!(m.get(&key), Some(None)))
            .unwrap_or(false);
        if known_absent {
            return;
        }
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
            let _ = entry.delete_credential();
        }
        if let Ok(mut m) = SECRET_CACHE.lock() {
            m.insert(key, None);
        }
        return;
    }

    // Skip redundant Keychain writes when the cached value is already identical.
    if let Ok(m) = SECRET_CACHE.lock() {
        if let Some(Some(existing)) = m.get(&key) {
            if existing == value {
                return;
            }
        }
    }

    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
        let _ = entry.set_password(value);
    }
    if let Ok(mut m) = SECRET_CACHE.lock() {
        m.insert(key, Some(value.to_string()));
    }
}

pub fn load_secret(id: &str, field: &str) -> Option<String> {
    let key = secret_key(id, field);
    if let Ok(m) = SECRET_CACHE.lock() {
        if let Some(cached) = m.get(&key) {
            return cached.clone();
        }
    }
    let loaded = keyring::Entry::new(KEYRING_SERVICE, &key)
        .ok()
        .and_then(|e| e.get_password().ok());
    if let Ok(mut m) = SECRET_CACHE.lock() {
        m.insert(key, loaded.clone());
    }
    loaded
}

pub fn delete_secrets(id: &str) {
    crate::entra_sso::clear_cached_token(id);
    for field in [
        "password",
        "access_token",
        "service_account_json",
        "google_client_secret",
        "google_refresh_token",
        "entra_refresh_sql",
        "entra_refresh_databricks",
        "entra_refresh_powerbi",
        "entra_refresh_powerbi_v2",
        "entra_refresh_fabric",
        "aws_sso_access_token",
        "ssh_password",
        "ssh_passphrase",
    ] {
        let key = secret_key(id, field);
        if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, &key) {
            let _ = entry.delete_credential();
        }
        if let Ok(mut m) = SECRET_CACHE.lock() {
            m.remove(&key);
        }
    }
}

fn needs_password(auth: &AuthMode) -> bool {
    matches!(auth, AuthMode::SqlAuth | AuthMode::AwsKeys)
}

fn needs_access_token(auth: &AuthMode) -> bool {
    matches!(
        auth,
        AuthMode::AccessToken | AuthMode::Pat | AuthMode::MotherDuck | AuthMode::AwsKeys
    )
}

fn load_connections_unlocked() -> Vec<ConnectionProfile> {
    let path = store_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut conns: Vec<ConnectionProfile> = serde_json::from_str(&text).unwrap_or_default();
    for c in &mut conns {
        if c.password.is_empty() && needs_password(&c.auth_mode) {
            if let Some(pw) = load_secret(&c.id, "password") {
                c.password = pw;
            }
        }
        if c.access_token.is_empty() && needs_access_token(&c.auth_mode) {
            if let Some(tok) = load_secret(&c.id, "access_token") {
                c.access_token = tok;
            }
        }
        if c.service_account_json.is_empty() && c.auth_mode == AuthMode::ServiceAccount {
            if let Some(sa) = load_secret(&c.id, "service_account_json") {
                c.service_account_json = sa;
            }
        }
        if c.google_client_secret.is_empty() && c.auth_mode == AuthMode::GoogleSso {
            if let Some(cs) = load_secret(&c.id, "google_client_secret") {
                c.google_client_secret = cs;
            }
        }
        if c.ssh_enabled {
            if c.ssh_password.is_empty() {
                if let Some(sp) = load_secret(&c.id, "ssh_password") {
                    c.ssh_password = sp;
                }
            }
            if c.ssh_passphrase.is_empty() {
                if let Some(sp) = load_secret(&c.id, "ssh_passphrase") {
                    c.ssh_passphrase = sp;
                }
            }
        }
    }
    conns
}

pub fn load_connections() -> Vec<ConnectionProfile> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_connections_unlocked()
}

fn save_connections_unlocked(conns: &[ConnectionProfile]) -> Result<(), String> {
    let path = store_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating config dir: {}", e))?;
    }

    // Store only relevant non-empty/changed secrets in OS Keychain and write scrubbed metadata to connections.json
    let mut sanitized: Vec<ConnectionProfile> = Vec::with_capacity(conns.len());
    for c in conns {
        if !c.password.is_empty() || needs_password(&c.auth_mode) {
            store_secret(&c.id, "password", &c.password);
        }
        if !c.access_token.is_empty() || needs_access_token(&c.auth_mode) {
            store_secret(&c.id, "access_token", &c.access_token);
        }
        if !c.service_account_json.is_empty() || c.auth_mode == AuthMode::ServiceAccount {
            store_secret(&c.id, "service_account_json", &c.service_account_json);
        }
        if !c.google_client_secret.is_empty() || c.auth_mode == AuthMode::GoogleSso {
            store_secret(&c.id, "google_client_secret", &c.google_client_secret);
        }
        if c.ssh_enabled || !c.ssh_password.is_empty() {
            store_secret(&c.id, "ssh_password", &c.ssh_password);
        }
        if c.ssh_enabled || !c.ssh_passphrase.is_empty() {
            store_secret(&c.id, "ssh_passphrase", &c.ssh_passphrase);
        }
        let mut clean = c.clone();
        clean.password = String::new();
        clean.access_token = String::new();
        clean.service_account_json = String::new();
        clean.google_client_secret = String::new();
        clean.ssh_password = String::new();
        clean.ssh_passphrase = String::new();
        sanitized.push(clean);
    }

    let json = serde_json::to_string_pretty(&sanitized)
        .map_err(|e| format!("Failed serializing connections: {}", e))?;
    let tmp_path = path.with_extension(format!("json.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp_path, json)
        .map_err(|e| format!("Failed writing temp connections.json: {}", e))?;
    if let Err(rename_err) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("Failed replacing connections.json: {}", rename_err));
    }
    Ok(())
}

pub fn save_connections(conns: &[ConnectionProfile]) -> Result<(), String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    save_connections_unlocked(conns)
}

/// Atomically upsert a connection profile, cleaning up obsolete Keychain secrets
/// when `auth_mode`/`ssh_enabled` changes and evicting stale per-profile Entra cache
/// when `group`, `tenant_id`, or `username` changes.
pub fn upsert_connection(mut profile: ConnectionProfile) -> Result<Vec<ConnectionProfile>, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if profile.id.trim().is_empty() {
        profile.id = uuid::Uuid::new_v4().to_string();
    }
    let mut conns = load_connections_unlocked();
    if let Some(existing) = conns.iter_mut().find(|c| c.id == profile.id) {
        // Delete obsolete secrets if auth_mode or ssh_enabled turned them off
        if needs_password(&existing.auth_mode) && !needs_password(&profile.auth_mode) && profile.password.is_empty() {
            delete_secret_field(&profile.id, "password");
        }
        if needs_access_token(&existing.auth_mode) && !needs_access_token(&profile.auth_mode) && profile.access_token.is_empty() {
            delete_secret_field(&profile.id, "access_token");
        }
        if existing.auth_mode == AuthMode::ServiceAccount && profile.auth_mode != AuthMode::ServiceAccount && profile.service_account_json.is_empty() {
            delete_secret_field(&profile.id, "service_account_json");
        }
        if existing.auth_mode == AuthMode::GoogleSso && profile.auth_mode != AuthMode::GoogleSso && profile.google_client_secret.is_empty() {
            delete_secret_field(&profile.id, "google_client_secret");
        }
        if existing.ssh_enabled && !profile.ssh_enabled {
            if profile.ssh_password.is_empty() {
                delete_secret_field(&profile.id, "ssh_password");
            }
            if profile.ssh_passphrase.is_empty() {
                delete_secret_field(&profile.id, "ssh_passphrase");
            }
        }
        // Clear stale per-profile Entra cache if identity attributes changed (e.g. moved to a new client folder)
        if existing.group != profile.group
            || existing.tenant_id != profile.tenant_id
            || existing.username != profile.username
        {
            crate::entra_sso::clear_cached_token(&profile.id);
        }
        *existing = profile;
    } else {
        conns.push(profile);
    }
    save_connections_unlocked(&conns)?;
    Ok(conns)
}

/// Atomically delete a connection profile and its Keychain secrets.
/// If this was the last connection sharing an Entra folder/tenant identity key,
/// also removes the shared Entra refresh tokens and cached access tokens.
pub fn remove_connection(id: &str) -> Result<Vec<ConnectionProfile>, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut conns = load_connections_unlocked();
    let removed = conns.iter().find(|c| c.id == id).cloned();
    conns.retain(|c| c.id != id);
    delete_secrets(id);

    if let Some(rem) = removed {
        if rem.auth_mode == AuthMode::EntraSso {
            let rem_key = crate::entra_sso::shared_identity_key(
                &rem.id,
                &rem.group,
                &rem.tenant_id,
                &rem.username,
            );
            let still_used = conns.iter().any(|c| {
                c.auth_mode == AuthMode::EntraSso
                    && crate::entra_sso::shared_identity_key(
                        &c.id,
                        &c.group,
                        &c.tenant_id,
                        &c.username,
                    ) == rem_key
            });
            if !still_used && rem_key != "__ephemeral__" && rem_key != rem.id {
                crate::entra_sso::clear_cached_token(&rem_key);
                for tag in [
                    crate::entra_sso::TAG_SQL,
                    crate::entra_sso::TAG_DATABRICKS,
                    crate::entra_sso::TAG_POWERBI,
                    crate::entra_sso::TAG_FABRIC,
                ] {
                    delete_secret_field(&rem_key, tag);
                }
            }
        }
    }

    save_connections_unlocked(&conns)?;
    Ok(conns)
}

fn snippets_path() -> PathBuf {
    data_dir().join("snippets.json")
}

fn starter_snippets() -> Vec<SavedSnippet> {
    vec![
        SavedSnippet {
            id: "starter-dupes".to_string(),
            name: "Find Duplicate Keys".to_string(),
            description: "Detect duplicate values for any key column in a table".to_string(),
            engine: String::new(),
            sql: "SELECT {{key_column}}, COUNT(*) AS cnt\nFROM {{table_name}}\nGROUP BY {{key_column}}\nHAVING COUNT(*) > 1\nORDER BY cnt DESC;".to_string(),
        },
        SavedSnippet {
            id: "starter-null-audit".to_string(),
            name: "Null Rate & Distinct Audit".to_string(),
            description: "Quick row count, null rate, and distinct count for a column".to_string(),
            engine: String::new(),
            sql: "SELECT\n  COUNT(*) AS total_rows,\n  SUM(CASE WHEN {{column_name}} IS NULL THEN 1 ELSE 0 END) AS null_rows,\n  COUNT(DISTINCT {{column_name}}) AS distinct_vals\nFROM {{table_name}};".to_string(),
        },
        SavedSnippet {
            id: "starter-date-window".to_string(),
            name: "Date-Filtered Metric Rollup".to_string(),
            description: "Aggregate a metric by category over a parameterized date window".to_string(),
            engine: String::new(),
            sql: "SELECT {{group_col}}, COUNT(*) AS row_cnt, SUM({{metric_col}}) AS total_val\nFROM {{table_name}}\nWHERE {{date_col}} >= '{{start_date:2026-01-01}}'\n  AND {{date_col}} < '{{end_date:2026-12-31}}'\nGROUP BY {{group_col}}\nORDER BY total_val DESC;".to_string(),
        },
        SavedSnippet {
            id: "starter-latest-per-key".to_string(),
            name: "Latest Row per Entity (ROW_NUMBER)".to_string(),
            description: "Deduplicate to the most recent snapshot per entity key".to_string(),
            engine: String::new(),
            sql: "WITH ranked AS (\n  SELECT *,\n         ROW_NUMBER() OVER (PARTITION BY {{key_column}} ORDER BY {{updated_col}} DESC) AS rn\n  FROM {{table_name}}\n)\nSELECT *\nFROM ranked\nWHERE rn = 1;".to_string(),
        },
    ]
}

pub fn load_snippets() -> Vec<SavedSnippet> {
    let path = snippets_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(list) = serde_json::from_str::<Vec<SavedSnippet>>(&text) {
            if !list.is_empty() {
                return list;
            }
        }
    }
    starter_snippets()
}

pub fn save_snippets(snippets: &[SavedSnippet]) -> Result<(), String> {
    let path = snippets_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating snippets dir: {}", e))?;
    }
    let json = serde_json::to_string_pretty(snippets)
        .map_err(|e| format!("Failed serializing snippets: {}", e))?;
    std::fs::write(&path, json).map_err(|e| format!("Failed writing snippets.json: {}", e))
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
