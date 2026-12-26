//! Local persistence for saved connection profiles.
//! Non-secret connection metadata lives in `connections.json`; passwords, tokens, and
//! service account JSON keys are stored securely in the OS Keychain (macOS Keychain /
//! Windows Credential Manager / Linux Secret Service).
//!
//! Portable Mode (zero admin rights): If `STREAMLINE_DATA_DIR` is set OR a `portable.txt`
//! marker file exists beside the running executable, non-secret config files are stored in
//! `<exe_dir>/data/` instead of the OS application data directory.

use crate::models::{AuthMode, ConnectionProfile, ExplorerOrder, SavedSnippet};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const KEYRING_SERVICE: &str = "com.streamline-analytics.studio";

/// Abstraction over OS Keychain so secret commit ordering and rollback can be verified deterministically (N02).
trait SecretBackend: Sync {
    fn get_secret(&self, key: &str) -> Result<Option<String>, String>;
    fn set_secret(&self, key: &str, value: &str) -> Result<(), String>;
    fn delete_secret(&self, key: &str) -> Result<(), String>;
}

struct OsKeyringBackend;

#[cfg(target_os = "macos")]
mod macos_refresh;

impl SecretBackend for OsKeyringBackend {
    fn get_secret(&self, key: &str) -> Result<Option<String>, String> {
        #[cfg(target_os = "macos")]
        if macos_refresh::is_refresh_token(key) {
            return macos_refresh::read(key);
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, key)
            .map_err(|e| format!("Keychain entry error for '{}': {}", key, e))?;
        match entry.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("Keychain read failed for '{}': {}", key, e)),
        }
    }

    fn set_secret(&self, key: &str, value: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        if let Some(result) = macos_refresh::update(key, value) {
            return result;
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, key)
            .map_err(|e| format!("Keychain entry error for '{}': {}", key, e))?;
        entry
            .set_password(value)
            .map_err(|e| format!("Keychain write failed for '{}': {}", key, e))
    }

    fn delete_secret(&self, key: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        macos_refresh::forget(key);
        let entry = keyring::Entry::new(KEYRING_SERVICE, key)
            .map_err(|e| format!("Keychain entry error for '{}': {}", key, e))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Keychain delete failed for '{}': {}", key, e)),
        }
    }
}

static OS_KEYRING: OsKeyringBackend = OsKeyringBackend;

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

/// Only publish successful OS mutations in the cache. In particular, a denied
/// write must remain retryable and must never look like a saved credential.
fn write_secret(key: &str, value: &str, backend: &dyn SecretBackend) -> Result<(), String> {
    let next = (!value.is_empty()).then_some(value);
    if SECRET_CACHE.lock().ok().is_some_and(|m| {
        m.get(key).is_some_and(|cached| cached.as_deref() == next)
    }) {
        return Ok(());
    }
    if let Some(value) = next {
        backend.set_secret(key, value)?;
    } else {
        backend.delete_secret(key)?;
    }
    if let Ok(mut m) = SECRET_CACHE.lock() {
        m.insert(key.into(), next.map(str::to_owned));
    }
    Ok(())
}

pub fn delete_secret_field(id: &str, field: &str) -> Result<(), String> {
    let key = secret_key(id, field);
    // Account switches must evict even if another process updated this item.
    OS_KEYRING.delete_secret(&key)?;
    if let Ok(mut m) = SECRET_CACHE.lock() {
        m.insert(key, None);
    }
    Ok(())
}

pub fn store_secret(id: &str, field: &str, value: &str) -> Result<(), String> {
    write_secret(&secret_key(id, field), value, &OS_KEYRING)
}

pub(crate) fn cached_secret(id: &str, field: &str) -> Option<String> {
    SECRET_CACHE.lock().ok()?.get(&secret_key(id, field))?.clone()
}

pub fn load_secret(id: &str, field: &str) -> Option<String> {
    try_load_secret(id, field).ok().flatten()
}

pub(crate) fn try_load_secret(id: &str, field: &str) -> Result<Option<String>, String> {
    let key = secret_key(id, field);
    if let Ok(m) = SECRET_CACHE.lock() {
        if let Some(cached) = m.get(&key) {
            return Ok(cached.clone());
        }
    }
    // Denial or a locked Keychain is not evidence that a secret is missing.
    let loaded = OS_KEYRING.get_secret(&key)?;
    if let Ok(mut m) = SECRET_CACHE.lock() {
        m.insert(key, loaded.clone());
    }
    Ok(loaded)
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
        let _ = OS_KEYRING.delete_secret(&key);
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

struct StoreFileLockGuard {
    _file: File,
}

/// Process-owned OS exclusive file lock (`flock` on Unix / `LockFileEx` on Windows) coordinating
/// Desktop (Tauri) and VS Code/Cursor RPC sidecar (H18). Never unlinks the lockfile and is
/// automatically released by the OS kernel if a process crashes, avoiding 60s timeout races.
fn acquire_store_file_lock_in(dir: &Path) -> Result<StoreFileLockGuard, String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("Failed creating config dir for lock: {}", e))?;
    let lock_path = dir.join(".store.lock");
    if let Ok(meta) = std::fs::symlink_metadata(&lock_path) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to use symlinked .store.lock.".to_string());
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("Failed opening store lock '{}': {}", lock_path.display(), e))?;
    file.lock()
        .map_err(|e| format!("Failed acquiring exclusive OS store lock: {}", e))?;
    Ok(StoreFileLockGuard { _file: file })
}

fn acquire_store_file_lock() -> Result<StoreFileLockGuard, String> {
    acquire_store_file_lock_in(&data_dir())
}

/// Write a file atomically with fsync so partial writes never corrupt store JSON.
fn atomic_write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if let Ok(pmeta) = std::fs::symlink_metadata(parent) {
            if pmeta.file_type().is_symlink() {
                return Err(format!(
                    "Refusing to write '{}' into symlinked directory.",
                    path.display()
                ));
            }
        }
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating config dir: {}", e))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to overwrite symlinked '{}'.", path.display()));
        }
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("json");
    let tmp_path = path.with_extension(format!("{}.{}.tmp", ext, uuid::Uuid::new_v4()));
    {
        let mut f = File::create(&tmp_path)
            .map_err(|e| format!("Failed creating temp file '{}': {}", tmp_path.display(), e))?;
        f.write_all(bytes)
            .map_err(|e| format!("Failed writing temp file '{}': {}", tmp_path.display(), e))?;
        let _ = f.sync_all();
    }
    if let Err(rename_err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("Failed replacing '{}': {}", path.display(), rename_err));
    }
    Ok(())
}

/// Strict connection loader used by all mutating and UI read paths (C04):
/// - Missing file (`NotFound`) returns `Ok(Vec::new())`.
/// - Existing blank (0-byte / whitespace-only), unreadable, symlinked, or malformed JSON
///   returns `Err(...)` so damaged files NEVER wipe existing profiles or overwrite backups!
fn read_profiles(path: &Path) -> Result<Vec<ConnectionProfile>, String> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to read symlinked connections.json.".to_string());
        }
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "Refusing to load or modify connections.json because the existing file could not be read: {}",
                e
            ));
        }
    };
    if text.trim().is_empty() {
        return Err(
            "Refusing to load or modify blank/zero-byte connections.json (possible truncated file; restore from connections.json.bak or remove the empty file first)."
                .to_string(),
        );
    }
    let conns: Vec<ConnectionProfile> = serde_json::from_str(&text).map_err(|e| {
        format!(
            "Refusing to modify connections.json because it contains invalid JSON (backup/fix the file first): {}",
            e
        )
    })?;
    Ok(conns)
}

pub fn scrub_profile(mut c: ConnectionProfile) -> ConnectionProfile {
    c.password.clear();
    c.access_token.clear();
    c.service_account_json.clear();
    c.google_client_secret.clear();
    c.ssh_password.clear();
    c.ssh_passphrase.clear();
    c
}

/// Listing profiles never touches a Keychain item, even for password-based
/// connections. Read strictly so a damaged store cannot appear to be empty.
pub fn try_load_connection_metadata() -> Result<Vec<ConnectionProfile>, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    Ok(read_profiles(&store_path())?.into_iter().map(scrub_profile).collect())
}

fn hydrate_profiles(conns: &mut [ConnectionProfile], backend: &dyn SecretBackend, use_cache: bool) -> Result<(), String> {
    let fetch_sec = |id: &str, field: &str| -> Result<Option<String>, String> {
        if use_cache {
            try_load_secret(id, field)
        } else {
            backend.get_secret(&secret_key(id, field))
        }
    };
    for c in conns {
        if c.password.is_empty() && needs_password(&c.auth_mode) {
            if let Some(pw) = fetch_sec(&c.id, "password")? {
                c.password = pw;
            }
        }
        if c.access_token.is_empty() && needs_access_token(&c.auth_mode) {
            if let Some(tok) = fetch_sec(&c.id, "access_token")? {
                c.access_token = tok;
            }
        }
        if c.service_account_json.is_empty() && c.auth_mode == AuthMode::ServiceAccount {
            if let Some(sa) = fetch_sec(&c.id, "service_account_json")? {
                c.service_account_json = sa;
            }
        }
        if c.google_client_secret.is_empty() && c.auth_mode == AuthMode::GoogleSso {
            if let Some(cs) = fetch_sec(&c.id, "google_client_secret")? {
                c.google_client_secret = cs;
            }
        }
        if c.ssh_enabled {
            if c.ssh_password.is_empty() {
                if let Some(sp) = fetch_sec(&c.id, "ssh_password")? {
                    c.ssh_password = sp;
                }
            }
            if c.ssh_passphrase.is_empty() {
                if let Some(sp) = fetch_sec(&c.id, "ssh_passphrase")? {
                    c.ssh_passphrase = sp;
                }
            }
        }
    }
    Ok(())
}

/// Resolve the endpoint from the same saved record as its secrets. Never attach
/// a saved password to a host supplied by a caller.
pub fn try_load_connection_by_id(id: &str) -> Result<ConnectionProfile, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    let profiles = read_profiles(&store_path())?;
    let mut p = profiles.iter().find(|p| p.id == id && !id.is_empty()).cloned()
        .ok_or("Saved connection not found.")?;
    if crate::headless_azure::enabled() {
        p = scrub_profile(p);
        crate::headless_azure::prepare(&mut p, &profiles)?;
    } else {
        hydrate_profiles(std::slice::from_mut(&mut p), &OS_KEYRING, true)?;
    }
    Ok(p)
}

/// A blank field on an existing connection means "keep" only while the saved
/// authentication target is unchanged. Database selection is a runtime override.
fn same_secret_target(saved: &ConnectionProfile, request: &ConnectionProfile) -> bool {
    saved.engine == request.engine
        && saved.auth_mode == request.auth_mode
        && saved.host.eq_ignore_ascii_case(&request.host)
        && saved.port == request.port
        && saved.username == request.username
        && saved.account == request.account
        && saved.http_path == request.http_path
        && saved.tenant_id == request.tenant_id
        && saved.google_client_id == request.google_client_id
        && saved.trust_server_certificate == request.trust_server_certificate
        && saved.ssl_mode == request.ssl_mode
        && saved.ssh_enabled == request.ssh_enabled
        && saved.ssh_host.eq_ignore_ascii_case(&request.ssh_host)
        && saved.ssh_port == request.ssh_port
        && saved.ssh_user == request.ssh_user
        && saved.ssh_key_path == request.ssh_key_path
}

/// Changing the authentication target must neither send its old credentials to
/// a new endpoint nor quietly erase a value hidden by the metadata-only editor.
fn check_credential_replacement(
    existing: &ConnectionProfile,
    next: &ConnectionProfile,
    lookup: impl Fn(&str, &str) -> Result<Option<String>, String>,
) -> Result<(), String> {
    if same_secret_target(existing, next) {
        return Ok(());
    }
    let previous = &existing.auth_mode;
    let current = &next.auth_mode;
    for (still_needed, field, supplied) in [
        (needs_password(previous) && needs_password(current), "password", &next.password),
        (needs_access_token(previous) && needs_access_token(current), "access_token", &next.access_token),
        (*previous == AuthMode::ServiceAccount && previous == current, "service_account_json", &next.service_account_json),
        (*previous == AuthMode::GoogleSso && previous == current, "google_client_secret", &next.google_client_secret),
        (existing.ssh_enabled && next.ssh_enabled, "ssh_password", &next.ssh_password),
        (existing.ssh_enabled && next.ssh_enabled, "ssh_passphrase", &next.ssh_passphrase),
    ] {
        if still_needed && supplied.is_empty() && lookup(&existing.id, field)?.is_some() {
            return Err(format!(
                "The account or connection target changed. Enter a new {} or explicitly clear saved credentials before saving.",
                field.replace('_', " ")
            ));
        }
    }
    Ok(())
}

/// Desktop requests carry metadata only. Rehydrate on use inside Rust, after
/// comparing with the authoritative saved endpoint. New or edited endpoints
/// may be tested with explicitly supplied credentials.
pub fn resolve_profile_for_use(mut profile: ConnectionProfile) -> Result<ConnectionProfile, String> {
    let auth = &profile.auth_mode;
    let missing = (needs_password(auth) && profile.password.is_empty())
        || (needs_access_token(auth) && profile.access_token.is_empty())
        || (*auth == AuthMode::ServiceAccount && profile.service_account_json.is_empty())
        || (*auth == AuthMode::GoogleSso && profile.google_client_secret.is_empty())
        || (profile.ssh_enabled && (profile.ssh_password.is_empty() || profile.ssh_passphrase.is_empty()));
    if !missing || profile.id.trim().is_empty() {
        return Ok(profile);
    }
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    let profiles = read_profiles(&store_path())?;
    if let Some(saved) = profiles.iter().find(|p| p.id == profile.id) {
        if same_secret_target(saved, &profile) {
            hydrate_profiles(std::slice::from_mut(&mut profile), &OS_KEYRING, true)?;
        }
    }
    Ok(profile)
}

fn try_load_connections_from_path_with_backend(
    path: &Path,
    backend: &dyn SecretBackend,
    use_cache: bool,
) -> Result<Vec<ConnectionProfile>, String> {
    let mut conns = read_profiles(path)?;
    hydrate_profiles(&mut conns, backend, use_cache)?;
    Ok(conns)
}

fn try_load_connections_from_path(path: &Path) -> Result<Vec<ConnectionProfile>, String> {
    try_load_connections_from_path_with_backend(path, &OS_KEYRING, true)
}

fn try_load_connections_unlocked() -> Result<Vec<ConnectionProfile>, String> {
    try_load_connections_from_path(&store_path())
}

/// Strict connection loader that surfaces malformed/blank file errors to Desktop & Extension UI (C04).
pub fn try_load_connections() -> Result<Vec<ConnectionProfile>, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    try_load_connections_unlocked()
}

pub fn load_connections() -> Vec<ConnectionProfile> {
    try_load_connections().unwrap_or_default()
}

#[derive(Debug, Clone)]
enum SecretMutation {
    Set { key: String, new_val: String, prev_val: Option<String> },
    Delete { key: String, prev_val: Option<String> },
}

fn stage_profile_secret_mutations(
    conns: &[ConnectionProfile],
    extra_deletes: &[String],
    backend: &dyn SecretBackend,
    use_cache: bool,
    patch: bool,
) -> Result<Vec<SecretMutation>, String> {
    // Only touch explicitly changed fields for a single-profile edit. An
    // explicit replacement takes precedence over clearing the prior value.
    let mut requested: std::collections::BTreeMap<String, Option<&str>> =
        extra_deletes.iter().map(|key| (key.clone(), None)).collect();
    for c in conns {
        let fields: [(&str, &str, bool); 6] = [
            ("password", &c.password, needs_password(&c.auth_mode)),
            ("access_token", &c.access_token, needs_access_token(&c.auth_mode)),
            ("service_account_json", &c.service_account_json, c.auth_mode == AuthMode::ServiceAccount),
            ("google_client_secret", &c.google_client_secret, c.auth_mode == AuthMode::GoogleSso),
            ("ssh_password", &c.ssh_password, c.ssh_enabled),
            ("ssh_passphrase", &c.ssh_passphrase, c.ssh_enabled),
        ];
        for (field, value, needed) in fields {
            if !value.is_empty() {
                requested.insert(secret_key(&c.id, field), Some(value));
            } else if needed && !patch {
                requested.insert(secret_key(&c.id, field), None);
            }
        }
    }
    let mut ops = Vec::new();
    for (key, next) in requested {
        let cached = if use_cache {
            SECRET_CACHE.lock().ok().and_then(|m| m.get(&key).cloned())
        } else {
            None
        };
        let prev = match cached {
            Some(v) => v,
            None => backend.get_secret(&key)?,
        };
        if next == prev.as_deref() {
            continue;
        }
        ops.push(match next {
            Some(value) => SecretMutation::Set { key, new_val: value.to_string(), prev_val: prev },
            None => SecretMutation::Delete { key, prev_val: prev },
        });
    }
    Ok(ops)
}

fn apply_secret_mutations_with_rollback(
    ops: &[SecretMutation],
    backend: &dyn SecretBackend,
    update_cache: bool,
) -> Result<(), String> {
    let mut applied: Vec<&SecretMutation> = Vec::new();
    for op in ops {
        let res = match op {
            SecretMutation::Set { key, new_val, .. } => backend.set_secret(key, new_val),
            SecretMutation::Delete { key, .. } => backend.delete_secret(key),
        };
        if let Err(err) = res {
            // Roll back already-applied Keychain ops in reverse order
            let mut rb_errs: Vec<String> = Vec::new();
            for prev_op in applied.iter().rev() {
                let (key, prev_val) = match prev_op {
                    SecretMutation::Set { key, prev_val, .. }
                    | SecretMutation::Delete { key, prev_val } => (key, prev_val),
                };
                let rb = match prev_val {
                    Some(v) => backend.set_secret(key, v),
                    None => backend.delete_secret(key),
                };
                if let Err(re) = rb {
                    rb_errs.push(re);
                }
            }
            return if rb_errs.is_empty() {
                Err(err)
            } else {
                Err(format!("{} (Keychain rollback errors: {})", err, rb_errs.join("; ")))
            };
        }
        applied.push(op);
    }
    if update_cache {
        if let Ok(mut cache) = SECRET_CACHE.lock() {
            for op in ops {
                match op {
                    SecretMutation::Set { key, new_val, .. } => {
                        cache.insert(key.clone(), Some(new_val.clone()));
                    }
                    SecretMutation::Delete { key, .. } => {
                        cache.insert(key.clone(), None);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Write scrubbed `connections.json` atomically FIRST, rotating `.bak` ONLY when the prior file
/// is validated non-empty JSON (C04), then commit staged Keychain ops with full rollback on error (N02).
fn save_connections_to_path_with_backend(
    path: &Path,
    conns: &[ConnectionProfile],
    extra_secret_deletes: &[String],
    backend: &dyn SecretBackend,
    use_cache: bool,
) -> Result<(), String> {
    persist_profiles(path, conns, None, extra_secret_deletes, backend, use_cache)
}

/// A complete save replaces stored secrets. A metadata operation supplies an
/// empty patch. A profile edit supplies only the edited record.
fn persist_profiles(
    path: &Path,
    conns: &[ConnectionProfile],
    secret_patch: Option<&[ConnectionProfile]>,
    extra_secret_deletes: &[String],
    backend: &dyn SecretBackend,
    use_cache: bool,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating config dir: {}", e))?;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to overwrite symlinked connections.json.".to_string());
        }
    }

    // Read existing bytes before replacing so we can (a) validate before rotating .bak (C04)
    // and (b) restore exact prior bytes if subsequent Keychain persistence fails (N02).
    let prev_disk_bytes: Option<Vec<u8>> = match std::fs::read(path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Failed reading existing connections.json before save: {}", e)),
    };
    if let Some(ref existing_bytes) = prev_disk_bytes {
        let existing_str = std::str::from_utf8(existing_bytes).unwrap_or("");
        let existing_valid = !existing_str.trim().is_empty()
            && serde_json::from_str::<Vec<ConnectionProfile>>(existing_str).is_ok();
        if existing_valid {
            let bak_path = path.with_extension("json.bak");
            let bak_is_symlink = std::fs::symlink_metadata(&bak_path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if bak_is_symlink {
                return Err("Refusing to overwrite symlinked connections.json.bak.".to_string());
            }
            atomic_write_file(&bak_path, existing_bytes)
                .map_err(|e| format!("Failed rotating connections.json.bak: {}", e))?;
        }
    }

    // Stage Keychain mutations BEFORE writing scrubbed metadata so we know exact prior secret values
    let staged_secrets = stage_profile_secret_mutations(
        secret_patch.unwrap_or(conns), extra_secret_deletes, backend, use_cache, secret_patch.is_some(),
    )?;

    let sanitized: Vec<_> = conns.iter().cloned().map(scrub_profile).collect();

    let json = serde_json::to_string_pretty(&sanitized)
        .map_err(|e| format!("Failed serializing connections: {}", e))?;

    // Commit connections.json FIRST: if disk replacement fails, Keychain & cache remain completely untouched (N02)
    atomic_write_file(path, json.as_bytes())?;

    // Commit staged Keychain ops AFTER disk commit: if Keychain fails, restore connections.json and propagate error (N02)
    if !staged_secrets.is_empty() {
        if let Err(kc_err) = apply_secret_mutations_with_rollback(&staged_secrets, backend, use_cache) {
            let restore_res = match &prev_disk_bytes {
                Some(b) => atomic_write_file(path, b),
                None => std::fs::remove_file(path).map_err(|e| e.to_string()),
            };
            return match restore_res {
                Ok(()) => Err(format!("Keychain update failed (profile changes rolled back): {}", kc_err)),
                Err(re) => Err(format!(
                    "Keychain update failed ({}) AND profile rollback failed ({}).",
                    kc_err, re
                )),
            };
        }
    }

    Ok(())
}

fn save_connections_unlocked(conns: &[ConnectionProfile]) -> Result<(), String> {
    save_connections_to_path_with_backend(&store_path(), conns, &[], &OS_KEYRING, true)
}

pub fn save_connections(conns: &[ConnectionProfile]) -> Result<(), String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    save_connections_unlocked(conns)
}

/// Atomically upsert a connection profile, cleaning up obsolete Keychain secrets
/// when `auth_mode`/`ssh_enabled` changes and evicting stale per-profile Entra cache
/// when `group`, `tenant_id`, or `username` changes.
pub fn upsert_connection(profile: ConnectionProfile) -> Result<Vec<ConnectionProfile>, String> {
    upsert_connection_with_options(profile, false)
}

/// Atomically upsert a connection profile with optional full clearing of prior Keychain secrets
/// AFTER validating `connections.json` and committing scrubbed JSON safely (C04, N02).
pub fn upsert_connection_with_options(
    mut profile: ConnectionProfile,
    clear_existing_secrets: bool,
) -> Result<Vec<ConnectionProfile>, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    if profile.id.trim().is_empty() {
        profile.id = uuid::Uuid::new_v4().to_string();
    }
    let mut conns = read_profiles(&store_path())?;
    let mut extra_deletes: Vec<String> = Vec::new();
    if clear_existing_secrets {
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
            extra_deletes.push(secret_key(&profile.id, field));
        }
    }
    let mut clear_entra_mem = clear_existing_secrets;
    if let Some(existing) = conns.iter_mut().find(|c| c.id == profile.id) {
        if !clear_existing_secrets {
            check_credential_replacement(existing, &profile, try_load_secret)?;
        }
        if !same_secret_target(existing, &profile) {
            // Never silently reuse a previous credential on a changed endpoint.
            for (needed, field) in [
                (needs_password(&existing.auth_mode), "password"),
                (needs_access_token(&existing.auth_mode), "access_token"),
                (existing.auth_mode == AuthMode::ServiceAccount, "service_account_json"),
                (existing.auth_mode == AuthMode::GoogleSso, "google_client_secret"),
                (existing.auth_mode == AuthMode::GoogleSso, "google_refresh_token"),
                (existing.ssh_enabled, "ssh_password"),
                (existing.ssh_enabled, "ssh_passphrase"),
            ] {
                if needed { extra_deletes.push(secret_key(&profile.id, field)); }
            }
        }
        if existing.group != profile.group
            || existing.tenant_id != profile.tenant_id
            || existing.username != profile.username
        {
            clear_entra_mem = true;
        }
        *existing = profile.clone();
    } else {
        conns.push(profile.clone());
    }
    persist_profiles(&store_path(), &conns, Some(std::slice::from_ref(&profile)), &extra_deletes, &OS_KEYRING, true)?;
    if clear_entra_mem {
        crate::entra_sso::clear_cached_token(&profile.id);
    }
    Ok(conns.into_iter().map(scrub_profile).collect())
}

/// Atomically delete a connection profile and its Keychain secrets.
/// Commits `connections.json` before mutating Keychain so disk errors never drop credentials (N02).
pub fn remove_connection(id: &str) -> Result<Vec<ConnectionProfile>, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    let mut conns = read_profiles(&store_path())?;
    let removed = conns.iter().find(|c| c.id == id).cloned();
    conns.retain(|c| c.id != id);

    let mut extra_deletes: Vec<String> = [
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
    ]
    .iter()
    .map(|f| secret_key(id, f))
    .collect();

    let mut clear_shared_entra: Option<String> = None;
    if let Some(ref rem) = removed {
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
                clear_shared_entra = Some(rem_key.clone());
                for tag in [
                    crate::entra_sso::TAG_SQL,
                    crate::entra_sso::TAG_DATABRICKS,
                    crate::entra_sso::TAG_POWERBI,
                    crate::entra_sso::TAG_FABRIC,
                ] {
                    extra_deletes.push(secret_key(&rem_key, tag));
                }
            }
        }
    }

    persist_profiles(&store_path(), &conns, Some(&[]), &extra_deletes, &OS_KEYRING, true)?;
    crate::entra_sso::clear_cached_token(id);
    if let Some(ref sk) = clear_shared_entra {
        crate::entra_sso::clear_cached_token(sk);
    }
    Ok(conns.into_iter().map(scrub_profile).collect())
}

fn snippets_path() -> PathBuf {
    data_dir().join("snippets.json")
}

fn explorer_order_path() -> PathBuf {
    data_dir().join("explorer_order.json")
}

const MAX_EXPLORER_ORDER_BYTES: usize = 256 * 1024;

/// Strict explorer_order.json loader: ONLY NotFound returns Default;
/// existing blank (0-byte), malformed JSON, symlinks, or read errors fail explicitly (C04/M16).
fn try_load_explorer_order_from_path(path: &Path) -> Result<ExplorerOrder, String> {
    use std::io::Read;
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to read symlinked explorer_order.json.".to_string());
        }
    }
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ExplorerOrder::default()),
        Err(e) => return Err(format!("Failed reading explorer_order.json: {}", e)),
    };
    let mut text = String::new();
    let n = file
        .take((MAX_EXPLORER_ORDER_BYTES + 1) as u64)
        .read_to_string(&mut text)
        .map_err(|e| format!("Failed reading explorer_order.json: {}", e))?;
    if n > MAX_EXPLORER_ORDER_BYTES {
        return Err("explorer_order.json exceeds 256 KB safety cap.".to_string());
    }
    if text.trim().is_empty() {
        return Err(
            "Refusing to load or overwrite blank/zero-byte explorer_order.json (remove or repair the file first)."
                .to_string(),
        );
    }
    serde_json::from_str(&text)
        .map_err(|e| format!("Corrupt explorer_order.json (refusing to overwrite): {}", e))
}

fn try_load_explorer_order_unlocked() -> Result<ExplorerOrder, String> {
    try_load_explorer_order_from_path(&explorer_order_path())
}

pub fn try_load_explorer_order() -> Result<ExplorerOrder, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    try_load_explorer_order_unlocked()
}

pub fn load_explorer_order() -> ExplorerOrder {
    try_load_explorer_order().unwrap_or_default()
}

fn merge_stale_explorer_order(current: &ExplorerOrder, incoming: &ExplorerOrder) -> ExplorerOrder {
    if current.revision <= incoming.revision {
        return ExplorerOrder {
            revision: current.revision.saturating_add(1),
            folder_order: incoming.folder_order.clone(),
            connection_order: incoming.connection_order.clone(),
        };
    }
    // H18: Incoming snapshot is behind on-disk revision — preserve caller's ordering while retaining
    // any folders or connection IDs added concurrently by another process (Desktop <-> VS Code).
    let mut merged_folders = incoming.folder_order.clone();
    for f in &current.folder_order {
        if !merged_folders.contains(f) {
            merged_folders.push(f.clone());
        }
    }
    let mut merged_conns = incoming.connection_order.clone();
    for (grp, disk_ids) in &current.connection_order {
        let entry = merged_conns.entry(grp.clone()).or_default();
        for id in disk_ids {
            if !entry.contains(id) {
                entry.push(id.clone());
            }
        }
    }
    ExplorerOrder {
        revision: current.revision.saturating_add(1),
        folder_order: merged_folders,
        connection_order: merged_conns,
    }
}

fn save_explorer_order_to_path(path: &Path, order: &ExplorerOrder) -> Result<ExplorerOrder, String> {
    if order.folder_order.len() > 500 {
        return Err("Too many folders in explorer order (max 500).".to_string());
    }
    let total_conns: usize = order.connection_order.values().map(|v| v.len()).sum();
    if order.connection_order.len() > 500 || total_conns > 2000 {
        return Err("Too many connections in explorer order (max 2000).".to_string());
    }
    let current = try_load_explorer_order_from_path(path)?;
    let next = merge_stale_explorer_order(&current, order);
    let json = serde_json::to_string_pretty(&next)
        .map_err(|e| format!("Failed serializing explorer order: {}", e))?;
    if json.len() > MAX_EXPLORER_ORDER_BYTES {
        return Err("Explorer order payload exceeds 256 KB safety cap.".to_string());
    }
    atomic_write_file(path, json.as_bytes())?;
    Ok(next)
}

fn save_explorer_order_unlocked(order: &ExplorerOrder) -> Result<ExplorerOrder, String> {
    save_explorer_order_to_path(&explorer_order_path(), order)
}

/// Atomically merge & persist custom Object Explorer folder & per-folder connection ordering (H18).
/// Returns the authoritative saved `ExplorerOrder` (including its new monotonic `revision`).
pub fn save_explorer_order(order: &ExplorerOrder) -> Result<ExplorerOrder, String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _flock = acquire_store_file_lock()?;
    save_explorer_order_unlocked(order)
}

/// Commit `connections.json` + `explorer_order.json` together with an explicit rollback & dual-error reporting (M16).
fn commit_connections_and_order_in_dir(
    dir: &Path,
    orig_conns: &[ConnectionProfile],
    next_conns: &[ConnectionProfile],
    next_order: &ExplorerOrder,
    backend: &dyn SecretBackend,
    use_cache: bool,
) -> Result<(Vec<ConnectionProfile>, ExplorerOrder), String> {
    let conn_path = dir.join("connections.json");
    let ord_path = dir.join("explorer_order.json");
    let tx_path = dir.join(".store.tx.json");

    // Write recoverable pre-commit journal marker before touching either file
    let tx_marker = serde_json::json!({
        "phase": "commit",
        "pid": std::process::id(),
    });
    let _ = atomic_write_file(&tx_path, tx_marker.to_string().as_bytes());

    persist_profiles(&conn_path, next_conns, Some(&[]), &[], backend, use_cache)?;
    match save_explorer_order_to_path(&ord_path, next_order) {
        Ok(saved_order) => {
            let _ = std::fs::remove_file(&tx_path);
            Ok((next_conns.to_vec(), saved_order))
        }
        Err(order_err) => {
            // Roll back connections.json; NEVER swallow a failed rollback (M16)
            match persist_profiles(&conn_path, orig_conns, Some(&[]), &[], backend, use_cache) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&tx_path);
                    Err(format!(
                        "Failed saving explorer_order.json (connections.json rolled back): {}",
                        order_err
                    ))
                }
                Err(rb_err) => Err(format!(
                    "Failed saving explorer_order.json ({}) AND failed rolling back connections.json ({}); recovery journal retained at '{}'.",
                    order_err,
                    rb_err,
                    tx_path.display()
                )),
            }
        }
    }
}

/// Transactionally move a connection into `target_group` AND update `explorer_order.json`
/// under a single cross-process OS lock (M16, H18).
pub fn move_connection_with_order(
    conn_id: &str,
    target_group: &str,
    before_conn_id: Option<&str>,
) -> Result<(Vec<ConnectionProfile>, ExplorerOrder), String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = data_dir();
    let _flock = acquire_store_file_lock_in(&dir)?;
    move_connection_with_order_in_dir(&dir, conn_id, target_group, before_conn_id, &OS_KEYRING, true)
}

fn move_connection_with_order_in_dir(
    dir: &Path,
    conn_id: &str,
    target_group: &str,
    before_conn_id: Option<&str>,
    backend: &dyn SecretBackend,
    use_cache: bool,
) -> Result<(Vec<ConnectionProfile>, ExplorerOrder), String> {
    let conn_path = dir.join("connections.json");
    let ord_path = dir.join("explorer_order.json");
    let orig_conns: Vec<_> = read_profiles(&conn_path)?.into_iter().map(scrub_profile).collect();
    let mut conns = orig_conns.clone();
    let target_clean = target_group.trim().to_string();

    let mut old_group = String::new();
    let mut found = false;
    for c in &mut conns {
        if c.id == conn_id {
            old_group = c.group.trim().to_string();
            c.group = target_clean.clone();
            found = true;
            break;
        }
    }
    if !found {
        return Err(format!("Connection '{}' not found.", conn_id));
    }

    let mut order = try_load_explorer_order_from_path(&ord_path)?;
    if !target_clean.is_empty() && !order.folder_order.iter().any(|f| f == &target_clean) {
        order.folder_order.push(target_clean.clone());
    }
    if old_group != target_clean {
        if let Some(old_list) = order.connection_order.get_mut(&old_group) {
            old_list.retain(|id| id != conn_id);
        }
    }
    // Build deterministic sibling order in target group
    let existing_rank: HashMap<String, usize> = order
        .connection_order
        .get(&target_clean)
        .map(|v| v.iter().enumerate().map(|(i, id)| (id.clone(), i)).collect())
        .unwrap_or_default();
    let mut siblings: Vec<String> = conns
        .iter()
        .filter(|c| c.group.trim() == target_clean && c.id != conn_id)
        .map(|c| c.id.clone())
        .collect();
    siblings.sort_by_key(|id| existing_rank.get(id).copied().unwrap_or(usize::MAX));
    if let Some(before_id) = before_conn_id.filter(|s| !s.is_empty()) {
        if let Some(idx) = siblings.iter().position(|id| id == before_id) {
            siblings.insert(idx, conn_id.to_string());
        } else {
            siblings.push(conn_id.to_string());
        }
    } else {
        siblings.push(conn_id.to_string());
    }
    order.connection_order.insert(target_clean.clone(), siblings);

    let result = commit_connections_and_order_in_dir(dir, &orig_conns, &conns, &order, backend, use_cache)?;
    if old_group != target_clean {
        crate::entra_sso::clear_cached_token(conn_id);
    }
    Ok(result)
}

/// Transactionally rename or ungroup an Object Explorer folder across ALL connections AND `explorer_order.json`
/// under a single cross-process lock (M16, H18). Never leaves half-renamed folders on failure.
pub fn rename_connection_group(
    old_group: &str,
    new_group: &str,
) -> Result<(Vec<ConnectionProfile>, ExplorerOrder), String> {
    let _guard = CONNECTIONS_IO_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = data_dir();
    let _flock = acquire_store_file_lock_in(&dir)?;
    rename_connection_group_in_dir(&dir, old_group, new_group, &OS_KEYRING, true)
}

fn rename_connection_group_in_dir(
    dir: &Path,
    old_group: &str,
    new_group: &str,
    backend: &dyn SecretBackend,
    use_cache: bool,
) -> Result<(Vec<ConnectionProfile>, ExplorerOrder), String> {
    let old_clean = old_group.trim();
    let new_clean = new_group.trim();
    let conn_path = dir.join("connections.json");
    let ord_path = dir.join("explorer_order.json");
    let orig_conns: Vec<_> = read_profiles(&conn_path)?.into_iter().map(scrub_profile).collect();
    let mut conns = orig_conns.clone();
    let mut changed_ids: Vec<String> = Vec::new();
    for c in &mut conns {
        if c.group.trim() == old_clean {
            c.group = new_clean.to_string();
            changed_ids.push(c.id.clone());
        }
    }
    let mut order = try_load_explorer_order_from_path(&ord_path)?;
    if new_clean.is_empty() {
        order.folder_order.retain(|f| f != old_clean);
        if let Some(moved) = order.connection_order.remove(old_clean) {
            let entry = order.connection_order.entry(String::new()).or_default();
            for id in moved {
                if !entry.contains(&id) {
                    entry.push(id);
                }
            }
        }
    } else {
        let mut next_folders: Vec<String> = Vec::new();
        for f in &order.folder_order {
            let mapped = if f == old_clean { new_clean } else { f.as_str() };
            if !next_folders.iter().any(|x| x == mapped) {
                next_folders.push(mapped.to_string());
            }
        }
        order.folder_order = next_folders;
        if let Some(moved) = order.connection_order.remove(old_clean) {
            let entry = order.connection_order.entry(new_clean.to_string()).or_default();
            for id in moved {
                if !entry.contains(&id) {
                    entry.push(id);
                }
            }
        }
    }
    let res = commit_connections_and_order_in_dir(dir, &orig_conns, &conns, &order, backend, use_cache)?;
    for id in changed_ids {
        crate::entra_sso::clear_cached_token(&id);
    }
    Ok(res)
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
        let id = format!("unit-test-{}", uuid::Uuid::new_v4());
        let test_id = id.as_str();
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

    #[test]
    fn denied_keychain_writes_are_not_cached_as_successful() {
        let backend = FakeSecretBackend::new();
        let id = uuid::Uuid::new_v4().to_string();
        let key = secret_key(&id, "fixture");
        *backend.fail_set_on_key.lock().unwrap() = Some(key.clone());
        assert!(write_secret(&key, "fixture", &backend).is_err());
        assert!(cached_secret(&id, "fixture").is_none());
        *backend.fail_set_on_key.lock().unwrap() = None;
        write_secret(&key, "fixture", &backend).unwrap();
        assert_eq!(cached_secret(&id, "fixture").as_deref(), Some("fixture"));
        write_secret(&key, "", &backend).unwrap();
        assert!(backend.get_secret(&key).unwrap().is_none());
    }

    #[test]
    fn refuses_mutation_on_malformed_connections_json() {
        let dir = std::env::temp_dir().join(format!("streamline-store-c04-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("connections.json");
        std::fs::write(&path, "{ invalid json !!!").unwrap();
        let res = try_load_connections_from_path(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(res.is_err(), "Malformed connections.json MUST error instead of returning empty vec");
        let err_msg = res.unwrap_err().to_ascii_lowercase();
        assert!(
            err_msg.contains("corrupt") || err_msg.contains("parse") || err_msg.contains("invalid") || err_msg.contains("refusing"),
            "Unexpected error message: {}",
            err_msg
        );
    }

    #[test]
    fn missing_connections_json_returns_empty_ok() {
        let dir = std::env::temp_dir().join(format!("streamline-store-missing-{}", uuid::Uuid::new_v4()));
        let path = dir.join("connections.json");
        let res = try_load_connections_from_path(&path);
        assert!(res.is_ok());
        assert!(res.unwrap().is_empty());
    }

    struct FakeSecretBackend {
        map: Mutex<HashMap<String, String>>,
        fail_set_on_key: Mutex<Option<String>>,
    }

    impl FakeSecretBackend {
        fn new() -> Self {
            Self {
                map: Mutex::new(HashMap::new()),
                fail_set_on_key: Mutex::new(None),
            }
        }
    }

    impl SecretBackend for FakeSecretBackend {
        fn get_secret(&self, key: &str) -> Result<Option<String>, String> {
            Ok(self.map.lock().unwrap().get(key).cloned())
        }
        fn set_secret(&self, key: &str, value: &str) -> Result<(), String> {
            if self.fail_set_on_key.lock().unwrap().as_deref() == Some(key) {
                return Err(format!("Simulated Keychain write failure for {}", key));
            }
            self.map.lock().unwrap().insert(key.to_string(), value.to_string());
            Ok(())
        }
        fn delete_secret(&self, key: &str) -> Result<(), String> {
            self.map.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn c04_p0_blank_and_invalid_connections_json_rejected_without_clobbering_backup() {
        let dir = std::env::temp_dir().join(format!("streamline-store-blank-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn_path = dir.join("connections.json");
        let bak_path = dir.join("connections.json.bak");
        let valid_backup = "[{\"id\":\"keep-me\"}]";
        std::fs::write(&bak_path, valid_backup).unwrap();

        // 1. Existing zero-byte file must be rejected by real mutation AND preserve valid backup
        std::fs::write(&conn_path, "").unwrap();
        let fake = FakeSecretBackend::new();
        let err = rename_connection_group_in_dir(&dir, "Old", "New", &fake, false).unwrap_err();
        assert!(err.to_ascii_lowercase().contains("blank") || err.to_ascii_lowercase().contains("zero-byte"), "Unexpected err: {}", err);
        assert_eq!(std::fs::read_to_string(&bak_path).unwrap(), valid_backup, "Valid backup MUST NOT be overwritten with zero bytes!");

        // 2. Existing invalid JSON must also be rejected AND preserve valid backup
        std::fs::write(&conn_path, "{broken").unwrap();
        let err2 = rename_connection_group_in_dir(&dir, "Old", "New", &fake, false).unwrap_err();
        assert!(err2.to_ascii_lowercase().contains("invalid json"));
        assert_eq!(std::fs::read_to_string(&bak_path).unwrap(), valid_backup);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h18_p0_stale_explorer_order_merge_and_atomic_move_preserve_concurrent_updates() {
        let dir = std::env::temp_dir().join(format!("streamline-store-h18-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ord_path = dir.join("explorer_order.json");

        // Process A saves initial order (rev 1)
        let ord_a = save_explorer_order_to_path(
            &ord_path,
            &ExplorerOrder {
                revision: 0,
                folder_order: vec!["Alpha".into()],
                connection_order: HashMap::from([("Alpha".into(), vec!["c1".into()])]),
            },
        )
        .unwrap();
        assert_eq!(ord_a.revision, 1);

        // Process B adds folder Beta (rev 2)
        let ord_b = save_explorer_order_to_path(
            &ord_path,
            &ExplorerOrder {
                revision: 1,
                folder_order: vec!["Alpha".into(), "Beta".into()],
                connection_order: HashMap::from([
                    ("Alpha".into(), vec!["c1".into()]),
                    ("Beta".into(), vec!["c2".into()]),
                ]),
            },
        )
        .unwrap();
        assert_eq!(ord_b.revision, 2);

        // Stale Process A (still at rev 1) adds Gamma — merge MUST preserve Beta & c2!
        let merged = save_explorer_order_to_path(
            &ord_path,
            &ExplorerOrder {
                revision: 1,
                folder_order: vec!["Gamma".into(), "Alpha".into()],
                connection_order: HashMap::from([
                    ("Alpha".into(), vec!["c1".into()]),
                    ("Gamma".into(), vec!["c3".into()]),
                ]),
            },
        )
        .unwrap();
        assert_eq!(merged.revision, 3);
        assert!(merged.folder_order.contains(&"Gamma".to_string()));
        assert!(merged.folder_order.contains(&"Alpha".to_string()));
        assert!(merged.folder_order.contains(&"Beta".to_string()));
        assert_eq!(merged.connection_order.get("Beta").unwrap(), &vec!["c2".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_edits_and_blank_patch_never_read_unrelated_credentials() {
        struct NoSecrets;
        impl SecretBackend for NoSecrets {
            fn get_secret(&self, _: &str) -> Result<Option<String>, String> { Err("unexpected lookup".into()) }
            fn set_secret(&self, _: &str, _: &str) -> Result<(), String> { Err("unexpected write".into()) }
            fn delete_secret(&self, _: &str) -> Result<(), String> { Err("unexpected delete".into()) }
        }
        let dir = std::env::temp_dir().join(format!("studio-lazy-store-{}", uuid::Uuid::new_v4()));
        let path = dir.join("connections.json");
        let saved = ConnectionProfile { id:"a".into(), group:"Folder".into(), auth_mode:AuthMode::SqlAuth, ..Default::default() };
        let pbi = ConnectionProfile { id:"b".into(), auth_mode:AuthMode::EntraSso, ..Default::default() };
        let records = [saved.clone(), pbi];
        persist_profiles(&path, &records, Some(&records), &[], &NoSecrets, false).unwrap();
        let (renamed,_) = rename_connection_group_in_dir(&dir,"Folder","New",&NoSecrets,false).unwrap();
        assert_eq!(renamed[0].group,"New");
        let (moved,_) = move_connection_with_order_in_dir(&dir,"a","Other",None,&NoSecrets,false).unwrap();
        assert_eq!(moved[0].group, "Other");
        let before=std::fs::read(&path).unwrap();
        let mut replacement=saved;
        replacement.password="test fixture".into();
        let err=persist_profiles(&path,&records,Some(&[replacement]),&[],&NoSecrets,false).unwrap_err();
        assert!(err.contains("unexpected lookup"));
        assert_eq!(before,std::fs::read(&path).unwrap());
        let _=std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secret_patches_preserve_blanks_clear_explicitly_and_refuse_redirection() {
        let fake=FakeSecretBackend::new();
        let p = ConnectionProfile {id:"profile".into(),host:"db.example.invalid".into(),username:"reader".into(),
            auth_mode:AuthMode::SqlAuth,..Default::default()};
        fake.set_secret("profile:password","marker").unwrap();
        assert!(stage_profile_secret_mutations(std::slice::from_ref(&p),&[],&fake,false,true).unwrap().is_empty());
        let mut changed=p.clone();
        changed.host="other.example.invalid".into();
        assert!(!same_secret_target(&p,&changed));
        let lookup = |id: &str, field: &str| fake.get_secret(&secret_key(id, field));
        assert!(check_credential_replacement(&p, &changed, lookup).is_err());
        assert_eq!(fake.get_secret("profile:password").unwrap().as_deref(), Some("marker"));
        changed.password = "replacement".into();
        assert!(check_credential_replacement(&p, &changed, lookup).is_ok());
        let mut renamed = p.clone();
        renamed.name = "Renamed".into();
        renamed.database = "Another database".into();
        check_credential_replacement(&p, &renamed, |_, _| panic!("metadata edit read a credential")).unwrap();
        changed=p.clone();
        changed.ssh_enabled=true;
        assert!(!same_secret_target(&p,&changed));
        let deletes=["profile:password".to_string()];
        let mut new=p.clone();
        new.password="marker".into();
        assert!(stage_profile_secret_mutations(&[new],&deletes,&fake,false,true).unwrap().is_empty());
        let ops=stage_profile_secret_mutations(&[p],&deletes,&fake,false,true).unwrap();
        apply_secret_mutations_with_rollback(&ops,&fake,false).unwrap();
        assert!(fake.get_secret("profile:password").unwrap().is_none());
    }

    #[test]
    fn m16_and_n02_fault_injection_rolls_back_on_keychain_or_second_file_error() {
        let dir = std::env::temp_dir().join(format!("streamline-store-n02-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn_path = dir.join("connections.json");
        let fake = FakeSecretBackend::new();

        let mut p = ConnectionProfile::default();
        p.id = "conn-1".into();
        p.name = "Prod PG".into();
        p.group = "OldFolder".into();
        p.auth_mode = AuthMode::SqlAuth;
        p.password = "initial-secret".into();

        // Initial clean save
        save_connections_to_path_with_backend(&conn_path, &[p.clone()], &[], &fake, false).unwrap();
        assert_eq!(fake.get_secret("conn-1:password").unwrap().as_deref(), Some("initial-secret"));

        // N02: Inject Keychain failure on password update -> connections.json MUST roll back to OldFolder
        *fake.fail_set_on_key.lock().unwrap() = Some("conn-1:password".into());
        let mut p_updated = p.clone();
        p_updated.group = "NewFolder".into();
        p_updated.password = "broken-secret".into();
        let err = save_connections_to_path_with_backend(&conn_path, &[p_updated], &[], &fake, false).unwrap_err();
        assert!(err.contains("Keychain update failed"), "Unexpected err: {}", err);
        let on_disk = try_load_connections_from_path_with_backend(&conn_path, &fake, false).unwrap();
        assert_eq!(on_disk[0].group, "OldFolder", "Profile metadata must roll back on Keychain failure");
        assert_eq!(fake.get_secret("conn-1:password").unwrap().as_deref(), Some("initial-secret"));

        // M16: Force explorer_order.json write failure (make it a corrupt/blank file) -> rename_connection_group rolls back connections.json!
        *fake.fail_set_on_key.lock().unwrap() = None;
        std::fs::write(dir.join("explorer_order.json"), "").unwrap();
        let err2 = rename_connection_group_in_dir(&dir, "OldFolder", "Renamed", &fake, false).unwrap_err();
        assert!(err2.to_ascii_lowercase().contains("blank") || err2.to_ascii_lowercase().contains("explorer_order"));
        let on_disk2 = try_load_connections_from_path_with_backend(&conn_path, &fake, false).unwrap();
        assert_eq!(on_disk2[0].group, "OldFolder", "connections.json must remain OldFolder on order error");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
