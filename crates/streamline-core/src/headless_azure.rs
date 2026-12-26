//! Explicit, process-local CLI mode for unattended checks. Nothing is written
//! back to the profile store. The Azure CLI owns the login and token refresh.
use crate::models::{AuthMode, ConnectionProfile, EngineKind};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Set once by the CLI at startup, never by an RPC or MCP request.
pub fn enable() {
    ENABLED.store(true, Ordering::Release);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

fn supported(p: &ConnectionProfile) -> bool {
    matches!(
        p.engine,
        EngineKind::PowerBi | EngineKind::Fabric | EngineKind::SqlServer
    ) && matches!(p.auth_mode, AuthMode::EntraSso | AuthMode::AzureCli)
}

/// A legacy saved workspace can omit the tenant. Infer the missing part only
/// from a unique explicit identity in the same non-empty connection group.
pub(crate) fn prepare(
    p: &mut ConnectionProfile,
    metadata: &[ConnectionProfile],
) -> Result<(), String> {
    if !supported(p) || p.ssh_enabled {
        return Err("--headless-azure requires a saved Power BI, Fabric or SQL Server connection using Entra SSO or Azure CLI without SSH.".into());
    }
    let group = p.group.trim();
    let user = p.username.trim().to_ascii_lowercase();
    let tenant = p.tenant_id.trim().to_ascii_lowercase();
    let tenant = match tenant.as_str() {
        "" | "common" | "organizations" => String::new(),
        _ => uuid::Uuid::parse_str(&tenant)
            .map_err(|_| "Set a tenant GUID to use --headless-azure.")?
            .to_string(),
    };
    let (tenant, user) = if !tenant.is_empty() && !user.is_empty() {
        (tenant, user)
    } else {
        let candidates: BTreeSet<_> = metadata
            .iter()
            .filter(|peer| {
                supported(peer)
                    && !group.is_empty()
                    && peer.group.trim().eq_ignore_ascii_case(group)
            })
            .filter_map(|peer| {
                let id = uuid::Uuid::parse_str(peer.tenant_id.trim())
                    .ok()?
                    .to_string();
                let login = peer.username.trim().to_ascii_lowercase();
                (!login.is_empty()
                    && (user.is_empty() || login == user)
                    && (tenant.is_empty() || tenant == id))
                    .then_some((id, login))
            })
            .collect();
        if candidates.len() != 1 {
            return Err("No unique Azure identity for this connection. Set a tenant GUID and username before using --headless-azure.".into());
        }
        candidates.into_iter().next().unwrap()
    };
    p.tenant_id = tenant;
    p.username = user;
    p.auth_mode = AuthMode::AzureCli;
    Ok(())
}

/// This is a routing check. The service validates the access token itself.
pub(crate) fn check_token(profile: &ConnectionProfile, token: &str) -> Result<(), String> {
    if !enabled() || profile.id.is_empty() {
        return Ok(());
    }
    let (tenant, user) = crate::entra_sso::extract_jwt_identity(token);
    check_account(profile, tenant.as_deref(), user.as_deref())
}

fn check_account(
    profile: &ConnectionProfile,
    tenant: Option<&str>,
    user: Option<&str>,
) -> Result<(), String> {
    if !profile.tenant_id.is_empty()
        && !profile.username.is_empty()
        && tenant.is_some_and(|id| id.eq_ignore_ascii_case(&profile.tenant_id))
        && user.is_some_and(|name| name.eq_ignore_ascii_case(&profile.username))
    {
        Ok(())
    } else {
        Err("Azure CLI account does not match the saved tenant and username. Select the matching Azure CLI session before retrying.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_profiles_only_use_unambiguous_peers_and_check_both_claims() {
        let id = uuid::Uuid::new_v4().to_string();
        let peer = ConnectionProfile {
            tenant_id: id.clone(),
            username: "User@example.invalid".into(),
            group: "Group".into(),
            engine: EngineKind::PowerBi,
            auth_mode: AuthMode::EntraSso,
            ..Default::default()
        };
        let mut profile = ConnectionProfile {
            tenant_id: String::new(),
            ..peer.clone()
        };
        let mut other = ConnectionProfile {
            group: "Different".into(),
            tenant_id: uuid::Uuid::new_v4().to_string(),
            ..peer.clone()
        };
        assert!(prepare(&mut profile, std::slice::from_ref(&other)).is_err());
        other.group = peer.group.clone();
        assert!(prepare(&mut profile, &[other, peer.clone()]).is_err());
        prepare(&mut profile, std::slice::from_ref(&peer)).unwrap();
        assert_eq!(profile.auth_mode, AuthMode::AzureCli);
        assert_eq!(peer.auth_mode, AuthMode::EntraSso);
        assert!(check_account(&profile, Some(&id), Some(&peer.username)).is_ok());
        assert!(check_account(&profile, None, Some(&peer.username)).is_err());
        assert!(check_account(&profile, Some(&id), Some("other@example.invalid")).is_err());
        assert!(check_account(&profile, Some("other"), Some(&peer.username)).is_err());
        profile.auth_mode = AuthMode::AccessToken;
        assert!(prepare(&mut profile, &[]).is_err());
    }
}
