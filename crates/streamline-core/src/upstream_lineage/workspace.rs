//! Map Fabric SQL connections to workspaces. Two clients can use the same database
//! name, so prefer an exact match against the server returned by Fabric.
use crate::models::ConnectionProfile;
use futures_util::stream::{self, StreamExt};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use streamline_dax::rest_fallback::{
    self as rest, FabricWorkspaceInfo, FabricWorkspaceItem as Item,
};

type Key = (String, String, String); // identity, SQL host, database
type Cached = (String, String, Instant);
type Resolution = (String, String, Option<Vec<Item>>);
const MAX_AGE: Duration = Duration::from_secs(600);
static CACHE: Lazy<Mutex<HashMap<Key, Cached>>> = Lazy::new(|| Mutex::new(HashMap::new()));

pub(super) fn clear_cache() {
    if let Ok(mut cache) = CACHE.lock() {
        cache.clear();
    }
}

const PICK: &str = "Choose the Fabric workspace in Edit Connection.";

#[derive(Default)]
struct Candidates {
    exact: usize,
    total: usize,
    failures: usize,
    // Keep at most one full workspace inventory, regardless of discovery order.
    best: Option<(FabricWorkspaceInfo, Vec<Item>)>,
}

impl Candidates {
    fn consider(&mut self, ws: FabricWorkspaceInfo, items: Vec<Item>, host_match: Option<bool>) {
        self.total += 1;
        match host_match {
            Some(true) => {
                self.exact += 1;
                self.best = Some((ws, items));
            }
            None if self.total == 1 => self.best = Some((ws, items)),
            _ => {}
        }
    }

    fn choose(self) -> Result<Option<(FabricWorkspaceInfo, Vec<Item>)>, String> {
        if self.exact == 1 {
            return Ok(self.best);
        }
        if self.total > 1 {
            return Err(format!("Several workspaces contain this database and the SQL server could not be matched uniquely. {PICK}"));
        }
        if self.failures > 0 {
            return Err(format!(
                "Could not inspect {} Fabric workspace(s). {PICK}",
                self.failures
            ));
        }
        if self.total == 1 && self.best.is_none() {
            return Err(format!(
                "The database name was found on a different SQL server. {PICK}"
            ));
        }
        // A unique name is sufficient only when the full scan completed and
        // there is no contradictory server information.
        Ok(self.best)
    }
}

async fn check_host(
    token: &str,
    workspace: &str,
    host: &str,
    database: &str,
    items: &[Item],
) -> Option<bool> {
    // Prefer the endpoint itself, then the backing object's metadata. Never
    // construct a URL from the configured server or the returned connection string.
    for kind in ["SQLEndpoint", "Warehouse", "Lakehouse"] {
        for item in items.iter().filter(|item| {
            item.display_name.trim().eq_ignore_ascii_case(database)
                && item.item_type.eq_ignore_ascii_case(kind)
        }) {
            if let Some(found) = rest::fabric_sql_host_matches(token, workspace, item, host).await {
                return Some(found);
            }
        }
    }
    None
}

pub(crate) async fn resolve_fabric_workspace_for_lakehouse(
    profile: &ConnectionProfile,
    token: &str,
    database: &str,
) -> Result<Option<Resolution>, String> {
    let database = database.trim();
    if database.is_empty() {
        return Ok(None);
    }
    let identity = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    let host = profile.host.trim().to_ascii_lowercase();
    let key = (identity, host, database.to_ascii_lowercase());
    if let Ok(cache) = CACHE.lock() {
        if let Some((id, name, at)) = cache.get(&key) {
            if at.elapsed() < MAX_AGE {
                return Ok(Some((id.clone(), name.clone(), None)));
            }
        }
    }

    let workspaces = rest::list_fabric_workspaces(token).await?;
    let mut results = stream::iter(workspaces)
        .map(|ws| async move {
            let items = rest::list_fabric_workspace_items(token, &ws.id, None).await?;
            if !items.iter().any(|item| {
                crate::fabric::is_database(&item.item_type)
                    && item.display_name.trim().eq_ignore_ascii_case(database)
            }) {
                return Ok::<_, String>(None);
            }
            let matched = check_host(token, &ws.id, &profile.host, database, &items).await;
            Ok(Some((ws, items, matched)))
        })
        .buffer_unordered(6);
    let mut candidates = Candidates::default();
    while let Some(result) = results.next().await {
        match result {
            Ok(Some((ws, items, matched))) => candidates.consider(ws, items, matched),
            Ok(None) => {}
            Err(_) => candidates.failures += 1,
        }
    }

    let Some((ws, items)) = candidates.choose()? else {
        return Ok(None);
    };
    if let Ok(mut cache) = CACHE.lock() {
        let now = Instant::now();
        cache.retain(|_, (_, _, ts)| ts.elapsed() < MAX_AGE);
        cache.insert(key, (ws.id.clone(), ws.display_name.clone(), now));
    }
    Ok(Some((ws.id, ws.display_name, Some(items))))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn candidate(id: &str) -> FabricWorkspaceInfo {
        FabricWorkspaceInfo {
            id: id.into(),
            display_name: "Example".into(),
        }
    }
    #[test]
    fn identical_database_names_resolve_by_host_in_either_order() {
        for order in [[false, true], [true, false]] {
            let mut candidates = Candidates::default();
            for hit in order {
                candidates.consider(
                    candidate(if hit { "right" } else { "wrong" }),
                    vec![],
                    Some(hit),
                );
            }
            assert_eq!(candidates.choose().unwrap().unwrap().0.id, "right");
        }
    }
    #[test]
    fn no_arbitrary_selection_or_mismatched_host() {
        for pair in [[None, None], [Some(true), Some(true)], [Some(false), None]] {
            let mut candidates = Candidates::default();
            for hit in pair {
                candidates.consider(candidate("one"), vec![], hit);
            }
            assert!(candidates.choose().unwrap_err().contains(PICK));
        }
        let mut candidates = Candidates::default();
        candidates.consider(candidate("one"), vec![], Some(false));
        assert!(candidates.choose().is_err());
    }
    #[test]
    fn only_a_complete_scan_can_use_a_unique_name_without_endpoint_data() {
        for failures in [0, 1] {
            let mut candidates = Candidates {
                failures,
                ..Default::default()
            };
            candidates.consider(candidate("one"), vec![], None);
            assert_eq!(candidates.choose().is_ok(), failures == 0);
        }
    }
}
