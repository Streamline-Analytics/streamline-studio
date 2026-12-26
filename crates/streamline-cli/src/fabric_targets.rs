//! The explorer can open a semantic model before a Power BI connection has
//! been saved. Only bind IDs returned by Fabric for this session's saved SQL
//! profile. Never hydrate SQL secrets onto a profile supplied over JSON-RPC.
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use streamline_core::fabric::{ExplorerInventory, ModelIdentity};
use streamline_core::models::{AuthMode, ConnectionProfile, EngineKind};
use streamline_core::{headless_azure, store};

#[derive(PartialEq)]
struct Parent {
    host: String,
    workspace: String,
    tenant: String,
    group: String,
    auth: AuthMode,
    user: String,
}

impl From<&ConnectionProfile> for Parent {
    fn from(p: &ConnectionProfile) -> Self {
        Self {
            host: p.host.clone(),
            workspace: p.warehouse.clone(),
            tenant: p.tenant_id.clone(),
            group: p.group.clone(),
            auth: p.auth_mode.clone(),
            user: p.username.clone(),
        }
    }
}

struct Listing {
    parent: Parent,
    identity: Option<ModelIdentity>,
    workspace: String,
    models: HashMap<String, String>,
}

static LISTINGS: LazyLock<Mutex<HashMap<String, Listing>>> = LazyLock::new(Default::default);
const STALE: &str =
    "Refresh the Fabric connection in Object Explorer and reopen the semantic model.";

pub fn remember(p: &ConnectionProfile, inventory: &ExplorerInventory) {
    if p.engine != EngineKind::Fabric || p.id.is_empty() || headless_azure::enabled() {
        return;
    }
    let Some(ws) = inventory.workspace_id.as_ref() else {
        return;
    };
    if uuid::Uuid::parse_str(ws).is_err() {
        return;
    }
    let models = inventory
        .items
        .iter()
        .filter(|o| {
            o.kind == "FABRIC_ITEM"
                && (o.item_type.eq_ignore_ascii_case("SemanticModel")
                    || o.item_type.eq_ignore_ascii_case("Dataset"))
                && uuid::Uuid::parse_str(&o.item_id).is_ok()
                && !o.name.trim().is_empty()
        })
        .map(|o| (o.item_id.clone(), o.name.clone()))
        .collect();
    LISTINGS.lock().unwrap_or_else(|e| e.into_inner()).insert(
        p.id.clone(),
        Listing {
            parent: Parent::from(p),
            identity: inventory.model_identity.clone(),
            workspace: ws.clone(),
            models,
        },
    );
}

pub fn resolve(id: &str) -> Result<ConnectionProfile, String> {
    if headless_azure::enabled() {
        return Err("Headless Azure RPC requires a saved connection.".into());
    }
    let saved = store::try_load_connection_metadata()?;
    resolve_from(id, &saved)
}

fn resolve_from(id: &str, saved: &[ConnectionProfile]) -> Result<ConnectionProfile, String> {
    let (parent_id, target) = id.rsplit_once(":model:").ok_or(STALE)?;
    let (ws, model) = target.split_once(':').ok_or(STALE)?;
    let parent = saved
        .iter()
        .find(|p| p.id == parent_id && p.engine == EngineKind::Fabric)
        .ok_or(STALE)?;
    let listings = LISTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let listing = listings.get(parent_id).ok_or(STALE)?;
    if listing.workspace != ws || listing.parent != Parent::from(parent) {
        return Err(STALE.into());
    }
    let name = listing.models.get(model).ok_or(STALE)?;
    // Use the inventory held by this process, never a tenant supplied over RPC.
    let identity = listing.identity.as_ref().filter(|_| parent.auth_mode == AuthMode::EntraSso);
    Ok(ConnectionProfile {
        id: id.into(),
        name: parent.name.clone(),
        group: parent.group.clone(),
        engine: EngineKind::PowerBi,
        host: ws.into(),
        warehouse: ws.into(),
        database: name.clone(),
        catalog: model.into(),
        tenant_id: identity.map_or(&parent.tenant_id, |i| &i.tenant_id).clone(),
        username: match parent.auth_mode {
            AuthMode::AzureCli | AuthMode::EntraSso => {
                identity.map_or(&parent.username, |i| &i.username).clone()
            }
            _ => String::new(),
        },
        auth_mode: match parent.auth_mode {
            AuthMode::AzureCli => AuthMode::AzureCli,
            _ => AuthMode::EntraSso,
        },
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use streamline_core::fabric::WorkspaceObject;

    #[test]
    fn only_models_from_the_current_inventory_can_bind_to_the_saved_parent() {
        let ws = uuid::Uuid::new_v4().to_string();
        let item = uuid::Uuid::new_v4().to_string();
        let mut parent = ConnectionProfile {
            id: "test:sql".into(),
            name: "Demo".into(),
            group: "Demo".into(),
            engine: EngineKind::Fabric,
            auth_mode: AuthMode::AzureCli,
            host: "sql.invalid".into(),
            ssh_enabled: true,
            password: "unused".into(),
            ..Default::default()
        };
        let id = format!("{}:model:{ws}:{item}", parent.id);
        let mut inventory = ExplorerInventory {
            workspace_id: Some(ws.clone()),
            model_identity: None,
            notice: None,
            items: vec![WorkspaceObject {
                item_id: item.clone(),
                item_type: "SemanticModel".into(),
                name: "Sales".into(),
                schema: "Demo".into(),
                kind: "FABRIC_ITEM",
                lineage_id: None,
            }],
        };
        let resolve = |p: &ConnectionProfile| resolve_from(&id, std::slice::from_ref(p));
        assert!(resolve(&parent).is_err());
        remember(&parent, &inventory);
        let bound = resolve(&parent).unwrap();
        assert_eq!(bound.engine, EngineKind::PowerBi);
        assert_eq!(bound.database, "Sales");
        assert_eq!(bound.host, ws);
        assert_eq!(bound.catalog, item);
        assert_eq!(bound.auth_mode, AuthMode::AzureCli);
        assert!(!bound.ssh_enabled && bound.password.is_empty());
        assert!(resolve_from(&id, &[]).is_err());
        assert!(resolve_from(&format!("{id}0"), &[parent.clone()]).is_err());
        parent.group = "Other".into();
        assert!(resolve(&parent).is_err());
        parent.auth_mode = AuthMode::EntraSso;
        let tenant = uuid::Uuid::new_v4().to_string();
        inventory.model_identity = Some(ModelIdentity {
            tenant_id: tenant.clone(),
            username: "guest@example.invalid".into(),
        });
        remember(&parent, &inventory);
        let model = resolve(&parent).unwrap();
        assert_eq!(model.tenant_id, tenant);
        assert_eq!(model.username, "guest@example.invalid");
        assert!(parent.tenant_id.is_empty());
        inventory.items[0].item_type = "Report".into();
        remember(&parent, &inventory);
        assert!(resolve(&parent).is_err());
    }
}
