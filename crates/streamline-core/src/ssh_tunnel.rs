//! Pure-Rust SSH Bastion Tunneling via `russh` (zero OpenSSH CLI dependency, 100% App Sandbox
//! and Windows Portable compatible). Transparently forwards TCP traffic for private VPC
//! PostgreSQL, MySQL, SQL Server, ClickHouse, and Trino servers through a jump host.

use crate::models::{ConnectionProfile, EngineKind};
use crate::store;
use russh::client::{self, Config, Handler};
use russh::keys::{load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

fn known_hosts_path() -> PathBuf {
    store::data_dir().join("ssh_known_hosts.json")
}

/// Verify an SSH bastion host key using `~/.ssh/known_hosts` (if present) and
/// TOFU (Trust-On-First-Use) SHA-256 fingerprint pinning in `ssh_known_hosts.json`.
/// Rejects connections immediately if a previously trusted bastion's host key changes.
pub fn verify_and_pin_host_key(
    host: &str,
    port: u16,
    fingerprint: &str,
    store_file: &std::path::Path,
) -> Result<(), String> {
    let host_key = if port == 22 {
        host.to_ascii_lowercase()
    } else {
        format!("[{}]:{}", host.to_ascii_lowercase(), port)
    };

    let mut pinned: HashMap<String, String> = std::fs::read_to_string(store_file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();

    if let Some(expected) = pinned.get(&host_key) {
        if expected == fingerprint {
            return Ok(());
        }
        return Err(format!(
            "SSH host key mismatch for {}! Expected {}, received {}. Possible MITM attack. If the bastion host key was intentionally rotated, remove '{}' from {}.",
            host_key,
            expected,
            fingerprint,
            host_key,
            store_file.display()
        ));
    }

    // Cross-check user's standard ~/.ssh/known_hosts if readable (for unhashed host entries)
    if let Some(home) = dirs::home_dir() {
        let user_kh = home.join(".ssh").join("known_hosts");
        if let Ok(content) = std::fs::read_to_string(&user_kh) {
            let mut matched_host_fps: Vec<String> = Vec::new();
            for line in content.lines() {
                let l = line.trim();
                if l.is_empty() || l.starts_with('#') || l.starts_with('@') || l.starts_with('|') {
                    continue;
                }
                let mut parts = l.split_whitespace();
                let Some(hosts_col) = parts.next() else { continue };
                let Some(key_type) = parts.next() else { continue };
                let Some(key_b64) = parts.next() else { continue };
                let host_matches = hosts_col
                    .split(',')
                    .any(|h| h.eq_ignore_ascii_case(&host_key) || (port == 22 && h.eq_ignore_ascii_case(host)));
                if host_matches {
                    let openssh_line = format!("{} {}", key_type, key_b64);
                    if let Ok(pk) = PublicKey::from_openssh(&openssh_line) {
                        matched_host_fps.push(pk.fingerprint(HashAlg::Sha256).to_string());
                    }
                }
            }
            if !matched_host_fps.is_empty() && !matched_host_fps.iter().any(|fp| fp == fingerprint) {
                return Err(format!(
                    "SSH host key for {} does not match ~/.ssh/known_hosts (received {}). Refusing connection to prevent MITM.",
                    host_key, fingerprint
                ));
            }
        }
    }

    // First time seeing this bastion: pin via TOFU
    if let Some(parent) = store_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    pinned.insert(host_key, fingerprint.to_string());
    if let Ok(json) = serde_json::to_string_pretty(&pinned) {
        let _ = std::fs::write(store_file, json);
    }
    Ok(())
}

struct BastionHandler {
    ssh_host: String,
    ssh_port: u16,
    rejection_reason: Arc<Mutex<Option<String>>>,
}

impl Handler for BastionHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let fp = server_public_key
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string();
        match verify_and_pin_host_key(&self.ssh_host, self.ssh_port, &fp, &known_hosts_path()) {
            Ok(()) => Ok(true),
            Err(reason) => {
                if let Ok(mut slot) = self.rejection_reason.lock() {
                    *slot = Some(reason);
                }
                Ok(false)
            }
        }
    }
}

pub struct SshTunnelGuard {
    accept_task: JoinHandle<()>,
    session: Arc<client::Handle<BastionHandler>>,
}

impl Drop for SshTunnelGuard {
    fn drop(&mut self) {
        self.accept_task.abort();
        let sess = self.session.clone();
        tokio::spawn(async move {
            let _ = sess
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        });
    }
}

fn default_engine_port(engine: &EngineKind) -> u16 {
    match engine {
        EngineKind::Postgres => 5432,
        EngineKind::Mysql => 3306,
        EngineKind::Clickhouse => 8443,
        EngineKind::Trino => 8080,
        _ => 1433,
    }
}

fn extract_host_and_port(profile: &ConnectionProfile) -> (String, u16, Option<String>) {
    let raw = profile.host.trim();
    if raw.starts_with("http://") || raw.starts_with("https://") {
        if let Ok(u) = url::Url::parse(raw) {
            let h = u.host_str().unwrap_or("127.0.0.1").to_string();
            let p = u
                .port_or_known_default()
                .unwrap_or_else(|| default_engine_port(&profile.engine));
            return (h, p, Some(u.scheme().to_string()));
        }
    }
    let port = if profile.port == 0 {
        default_engine_port(&profile.engine)
    } else {
        profile.port
    };
    (raw.to_string(), port, None)
}

/// If `profile.ssh_enabled` is true, opens a local loopback TCP forwarder through the SSH bastion
/// and returns a rewritten `ConnectionProfile` pointing at `127.0.0.1:<local_port>` plus a guard
/// that closes the tunnel on drop.
pub async fn maybe_open_tunnel(
    profile: &ConnectionProfile,
) -> Result<(ConnectionProfile, Option<SshTunnelGuard>), String> {
    if !profile.ssh_enabled || profile.ssh_host.trim().is_empty() {
        return Ok((profile.clone(), None));
    }

    if !matches!(
        profile.engine,
        EngineKind::SqlServer
            | EngineKind::Fabric
            | EngineKind::Postgres
            | EngineKind::Mysql
            | EngineKind::Clickhouse
            | EngineKind::Trino
    ) {
        return Ok((profile.clone(), None));
    }

    let ssh_host = profile.ssh_host.trim().to_string();
    let ssh_port = if profile.ssh_port == 0 { 22 } else { profile.ssh_port };
    let ssh_user = if profile.ssh_user.trim().is_empty() {
        return Err("SSH Bastion username is required when SSH Tunnel is enabled.".to_string());
    } else {
        profile.ssh_user.trim().to_string()
    };

    let (target_host, target_port, url_scheme) = extract_host_and_port(profile);
    if target_host.is_empty() {
        return Err("Target database hostname is required for SSH Tunnel forwarding.".to_string());
    }

    let cfg = Arc::new(Config {
        inactivity_timeout: Some(std::time::Duration::from_secs(120)),
        ..Default::default()
    });
    let rejection_reason = Arc::new(Mutex::new(None));
    let handler = BastionHandler {
        ssh_host: ssh_host.clone(),
        ssh_port,
        rejection_reason: rejection_reason.clone(),
    };
    let mut handle = client::connect(cfg, (ssh_host.as_str(), ssh_port), handler)
        .await
        .map_err(|e| {
            if let Ok(slot) = rejection_reason.lock() {
                if let Some(reason) = slot.as_ref() {
                    return reason.clone();
                }
            }
            format!("SSH Bastion connect ({}:{}) failed: {}", ssh_host, ssh_port, e)
        })?;

    let authed = if !profile.ssh_key_path.trim().is_empty() {
        let key_path = profile.ssh_key_path.trim();
        let pass = if profile.ssh_passphrase.is_empty() {
            None
        } else {
            Some(profile.ssh_passphrase.as_str())
        };
        let key_pair = load_secret_key(key_path, pass)
            .map_err(|e| format!("Failed loading SSH private key '{}': {}", key_path, e))?;
        let best_hash = handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten();
        let auth_res = handle
            .authenticate_publickey(
                &ssh_user,
                PrivateKeyWithHashAlg::new(Arc::new(key_pair), best_hash),
            )
            .await
            .map_err(|e| format!("SSH public-key auth failed: {}", e))?;
        auth_res.success()
    } else if !profile.ssh_password.is_empty() {
        let auth_res = handle
            .authenticate_password(&ssh_user, &profile.ssh_password)
            .await
            .map_err(|e| format!("SSH password auth failed: {}", e))?;
        auth_res.success()
    } else {
        return Err(
            "Provide either an SSH Private Key path or an SSH Password for Bastion authentication."
                .to_string(),
        );
    };

    if !authed {
        return Err(format!(
            "SSH Bastion authentication rejected for user '{}' on {}:{}.",
            ssh_user, ssh_host, ssh_port
        ));
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("SSH tunnel local bind failed: {}", e))?;
    let local_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let session = Arc::new(handle);
    let sess_for_loop = session.clone();
    let t_host = target_host.clone();

    let accept_task = tokio::spawn(async move {
        while let Ok((mut local_stream, _)) = listener.accept().await {
            let s = sess_for_loop.clone();
            let h = t_host.clone();
            tokio::spawn(async move {
                if let Ok(ch) = s
                    .channel_open_direct_tcpip(h, target_port as u32, "127.0.0.1", local_port as u32)
                    .await
                {
                    let mut remote_stream = ch.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut local_stream, &mut remote_stream).await;
                }
            });
        }
    });

    let mut tunneled = profile.clone();
    tunneled.ssh_enabled = false; // avoid recursion
    if let Some(scheme) = url_scheme {
        tunneled.host = format!("{}://127.0.0.1:{}", scheme, local_port);
        tunneled.port = local_port;
    } else {
        tunneled.host = "127.0.0.1".to_string();
        tunneled.port = local_port;
    }
    // Self-signed / hostname-mismatch cert tolerance when tunneling over 127.0.0.1
    tunneled.trust_server_certificate = true;

    Ok((
        tunneled,
        Some(SshTunnelGuard {
            accept_task,
            session,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tofu_host_key_pins_and_blocks_mitm_change() {
        let tmp = std::env::temp_dir().join(format!("ssh_kh_{}.json", uuid::Uuid::new_v4()));
        // 1. First connection pins host key
        assert!(verify_and_pin_host_key("bastion.example.internal", 22, "SHA256:aaa111", &tmp).is_ok());
        // 2. Subsequent connection with same key succeeds
        assert!(verify_and_pin_host_key("bastion.example.internal", 22, "SHA256:aaa111", &tmp).is_ok());
        // 3. Changed key (MITM) is rejected loudly
        let err = verify_and_pin_host_key("bastion.example.internal", 22, "SHA256:evil999", &tmp)
            .expect_err("changed host key must be rejected");
        assert!(err.contains("mismatch") && err.contains("MITM"));
        let _ = std::fs::remove_file(&tmp);
    }
}
