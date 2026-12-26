//! Fabric items are workspace-scoped. Keep their service IDs separate from display
//! names, SQL catalog names and the semantic models in the same workspace.
use crate::models::{AuthMode, ConnectionProfile, EngineKind};
use crate::{powerbi, upstream_lineage};
use streamline_dax::rest_fallback::{self as rest, FabricWorkspaceItem as Item};

#[derive(Debug, serde::Serialize)]
pub struct WorkspaceObject {
    pub schema: String,
    pub name: String,
    pub kind: &'static str,
    pub item_type: String,
    pub item_id: String,
    pub lineage_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeKind {
    Notebook,
    Pipeline,
    CopyJob,
}

impl CodeKind {
    pub(crate) fn parse(item_type: &str) -> Option<Self> {
        match item_type.to_ascii_lowercase().as_str() {
            "notebook" => Some(Self::Notebook),
            "datapipeline" | "pipeline" => Some(Self::Pipeline),
            "copyjob" | "copy_job" => Some(Self::CopyJob),
            _ => None,
        }
    }
    fn kind(self) -> &'static str {
        match self {
            Self::Notebook => "NOTEBOOK",
            Self::Pipeline => "PIPELINE",
            Self::CopyJob => "COPY_JOB",
        }
    }
    fn resource(self) -> &'static str {
        match self {
            Self::Notebook => "notebooks",
            Self::Pipeline => "dataPipelines",
            Self::CopyJob => "copyJobs",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Notebook => "notebook-content.ipynb",
            Self::Pipeline => "pipeline-content.json",
            Self::CopyJob => "copyjob-content.json",
        }
    }
    fn node_id(self, workspace: &str, id: &str) -> String {
        activity::code_id(self.kind(), workspace, id)
    }
}

fn objects(ws: &str, label: &str, items: Vec<Item>) -> Vec<WorkspaceObject> {
    let mut entries: Vec<_> = items
        .into_iter()
        .map(|i| {
            let code = CodeKind::parse(&i.item_type);
            WorkspaceObject {
                schema: label.to_owned(),
                name: i.display_name,
                kind: code.map(CodeKind::kind).unwrap_or("FABRIC_ITEM"),
                item_type: i.item_type,
                lineage_id: code.map(|k| k.node_id(ws, &i.id)),
                item_id: i.id,
            }
        })
        .collect();
    entries.sort_by_cached_key(|i| (i.item_type.to_ascii_lowercase(), i.name.to_lowercase()));
    entries
}

pub(crate) async fn resolve_pbi_workspace(
    p: &ConnectionProfile,
) -> Result<(String, String), String> {
    let host = rest::extract_workspace_segment(&p.host);
    for id in [p.warehouse.trim(), &host] {
        if let Ok(guid) = uuid::Uuid::parse_str(id) {
            return Ok((guid.to_string(), p.name.clone()));
        }
    }
    let token = powerbi::resolve_token(p)
        .await?
        .ok_or("Sign in to Power BI to resolve this workspace.")?;
    let ws = rest::resolve_workspace(&token, &p.host).await?;
    Ok((ws.id, ws.name))
}

struct Inventory {
    token: String,
    id: String,
    label: String,
    items: Vec<Item>,
}

async fn inventory(
    p: &ConnectionProfile,
    databases: &[String],
) -> Result<Option<Inventory>, String> {
    if !matches!(p.engine, EngineKind::Fabric | EngineKind::PowerBi)
        || p.host.trim().to_ascii_lowercase().starts_with("asazure://")
    {
        return Ok(None);
    }
    let Some(token) = powerbi::resolve_fabric_token(p).await? else {
        return Ok(None);
    };
    let found = inventory_with_token(p, databases, token).await?;
    found
        .map(Some)
        .ok_or_else(|| unavailable_inventory(p).to_owned())
}

fn unavailable_inventory(p: &ConnectionProfile) -> &'static str {
    if p.engine == EngineKind::PowerBi {
        "Fabric returned HTTP 404 for this workspace. Check the workspace and Microsoft account. Power BI discovery is separate."
    } else {
        "Fabric returned HTTP 404. Check the workspace ID in Edit Connection."
    }
}

async fn inventory_with_token(
    p: &ConnectionProfile,
    databases: &[String],
    token: String,
) -> Result<Option<Inventory>, String> {
    let (id, label, preloaded) = if p.engine == EngineKind::PowerBi {
        let (id, name) = resolve_pbi_workspace(p).await?;
        (id, name, None)
    } else if !p.warehouse.trim().is_empty() {
        let id = uuid::Uuid::parse_str(p.warehouse.trim())
            .map_err(|_| "Invalid Fabric workspace ID. Choose a workspace in Edit Connection.")?;
        (id.to_string(), p.name.clone(), None)
    } else {
        let hint = databases
            .iter()
            .chain(std::iter::once(&p.database))
            .map(|s| s.trim())
            .find(|s| {
                !matches!(
                    s.to_ascii_lowercase().as_str(),
                    "" | "master" | "tempdb" | "model" | "msdb"
                )
            })
            .ok_or("Select a Lakehouse or specify a Fabric workspace ID.")?;
        upstream_lineage::resolve_fabric_workspace_for_lakehouse(p, &token, hint)
            .await?
            .ok_or(
                "Could not locate this database. Choose the Fabric workspace in Edit Connection.",
            )?
    };
    let items = match preloaded {
        Some(items) => items,
        None => match rest::try_list_fabric_workspace_items(&token, &id, None).await? {
            Some(items) => items,
            None => return Ok(None),
        },
    };
    Ok(Some(Inventory {
        token,
        id,
        label,
        items,
    }))
}

/// Routing hints from the Entra session that successfully read this workspace.
/// They belong to the temporary model targets, never the saved SQL connection.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ModelIdentity {
    pub tenant_id: String,
    pub username: String,
}

fn model_identity(p: &ConnectionProfile, token: &str) -> Option<ModelIdentity> {
    if p.engine != EngineKind::Fabric || p.auth_mode != AuthMode::EntraSso {
        return None;
    }
    let (tenant, user) = crate::entra_sso::extract_jwt_identity(token);
    Some(ModelIdentity {
        tenant_id: uuid::Uuid::parse_str(&tenant?).ok()?.to_string(),
        username: user?,
    })
}

#[derive(Debug, serde::Serialize)]
pub struct ExplorerInventory {
    /// Resolved by the service, even for a SQL profile with no saved workspace ID.
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_identity: Option<ModelIdentity>,
    pub items: Vec<WorkspaceObject>,
    pub notice: Option<String>,
}

/// Explicit workspace picker for a Fabric SQL connection. Return only workspace
/// labels and IDs. Metadata endpoints always stay on the Microsoft API origin.
pub async fn workspace_choices(
    p: &ConnectionProfile,
) -> Result<Vec<rest::FabricWorkspaceInfo>, String> {
    if p.engine != EngineKind::Fabric {
        return Err("Choose a Fabric SQL connection.".into());
    }
    let token = powerbi::resolve_fabric_token(p)
        .await?
        .ok_or("Sign in to Microsoft Fabric first.")?;
    let mut choices = rest::list_fabric_workspaces(&token).await?;
    choices.sort_by_cached_key(|ws| ws.display_name.to_lowercase());
    Ok(choices)
}

/// A workspace can expose the Power BI REST APIs while the Fabric inventory
/// is unavailable. Show reports if accessible without guessing a licence tier.
/// Strict CLI, MCP and lineage paths continue to report missing Fabric coverage.
async fn explorer_fallback(p: &ConnectionProfile, reason: &str) -> ExplorerInventory {
    let mut view = ExplorerInventory {
        workspace_id: None,
        model_identity: None,
        items: vec![],
        notice: Some(reason.to_owned()),
    };
    if p.engine != EngineKind::PowerBi {
        return view;
    }
    let token = if p.auth_mode == AuthMode::EntraSso {
        crate::entra_sso::session_powerbi_token(p)
    } else {
        powerbi::resolve_token(p).await.ok().flatten()
    };
    let Some(token) = token else { return view };
    let Ok((id, label)) = resolve_pbi_workspace(p).await else {
        return view;
    };
    match rest::list_workspace_reports(&token, &id).await {
        Ok(reports) => {
            view.items = reports
                .into_iter()
                .map(|r| WorkspaceObject {
                    schema: label.clone(),
                    name: r.name,
                    kind: "FABRIC_ITEM",
                    item_type: "Report".into(),
                    item_id: r.id,
                    lineage_id: None,
                })
                .collect();
            view.items.sort_by_cached_key(|r| r.name.to_lowercase());
        }
        Err(_) => {
            view.notice = Some(format!(
                "{reason} Power BI report listing is also unavailable."
            ))
        }
    }
    view
}

pub async fn explorer_workspace_items(
    p: &ConnectionProfile,
    databases: &[String],
    connect_fabric: bool,
) -> Result<ExplorerInventory, String> {
    let empty = || ExplorerInventory {
        workspace_id: None,
        model_identity: None,
        items: vec![],
        notice: None,
    };
    if !matches!(p.engine, EngineKind::Fabric | EngineKind::PowerBi)
        || (p.engine == EngineKind::PowerBi
            && (powerbi::is_local_desktop(p)
                || p.host.trim().to_ascii_lowercase().starts_with("asazure://")))
    {
        return Ok(empty());
    }
    let token = if p.auth_mode == AuthMode::EntraSso && !connect_fabric {
        let Some(token) = crate::entra_sso::session_fabric_token(p).await else {
            return Ok(explorer_fallback(
                p,
                "Connect Fabric to include workspace items and upstream code.",
            )
            .await);
        };
        token
    } else {
        if connect_fabric && p.auth_mode == AuthMode::EntraSso {
            crate::entra_sso::clear_cached_token_for_group(
                &p.id,
                &p.group,
                &p.tenant_id,
                &p.username,
                crate::entra_sso::TAG_FABRIC,
            );
        }
        let Some(token) = powerbi::resolve_fabric_token(p).await? else {
            return Ok(empty());
        };
        token
    };
    explorer_result(p, inventory_with_token(p, databases, token).await).await
}

// Keep a failed Fabric listing separate from Power BI availability. Do not
// cache a rejected access token for a later explicit trace or sign-in.
async fn explorer_result(
    p: &ConnectionProfile,
    result: Result<Option<Inventory>, String>,
) -> Result<ExplorerInventory, String> {
    match result {
        Ok(Some(inv)) => Ok(ExplorerInventory {
            model_identity: model_identity(p, &inv.token),
            items: objects(&inv.id, &inv.label, inv.items),
            workspace_id: Some(inv.id),
            notice: None,
        }),
        Ok(None) => Ok(explorer_fallback(p, unavailable_inventory(p)).await),
        Err(reason) => {
            if p.auth_mode == AuthMode::EntraSso
                && (reason.contains("HTTP 401") || reason.contains("HTTP 403"))
            {
                crate::entra_sso::clear_cached_token_for_group(
                    &p.id,
                    &p.group,
                    &p.tenant_id,
                    &p.username,
                    crate::entra_sso::TAG_FABRIC,
                );
            }
            if p.engine == EngineKind::PowerBi {
                Ok(explorer_fallback(p, &reason).await)
            } else {
                Err(reason)
            }
        }
    }
}

pub async fn list_workspace_items(
    p: &ConnectionProfile,
    databases: &[String],
) -> Result<Vec<WorkspaceObject>, String> {
    Ok(match inventory(p, databases).await? {
        Some(inv) => objects(&inv.id, &inv.label, inv.items),
        None => vec![],
    })
}

use futures_util::stream::{self, StreamExt};
use once_cell::sync::Lazy;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use streamline_dax::models::ExternalUpstreamNode as Node;
use streamline_dax::upstream_parser::{
    self as parser,
    fabric::{self as activity, Lineage},
};

enum Definition {
    Notebook {
        code: String,
        sql: Vec<String>,
        lakehouse: String,
    },
    Json(String),
}

fn notebook(parts: Vec<(String, String)>) -> Result<Definition, String> {
    let mut code = String::new();
    let mut sql = Vec::new();
    let mut lakehouse = None;
    let mut found = false;
    for (path, text) in parts {
        let path = path.to_ascii_lowercase();
        if path.ends_with(".ipynb") {
            // Never treat a malformed notebook JSON document, including cell outputs,
            // as executable code or as a successful parse.
            let valid = serde_json::from_str::<serde_json::Value>(&text)
                .is_ok_and(|v| v["cells"].is_array());
            if !valid {
                continue;
            }
            let (py, cells) = parser::extract_ipynb_source(&text);
            code.push_str(&py);
            sql.extend(cells);
            lakehouse = lakehouse.or_else(|| parser::extract_ipynb_default_lakehouse(&text));
        } else if path.ends_with(".py") || path.ends_with(".scala") || path.ends_with(".r") {
            let (lh, cells) = parser::extract_fabric_py_meta_and_sql(&text);
            lakehouse = lakehouse.or(lh);
            sql.extend(cells);
            code.push_str(&text);
            code.push('\n');
        } else if path.ends_with(".sql") {
            sql.push(text);
        } else {
            continue;
        }
        found = true;
    }
    if !found {
        return Err("Missing notebook code in definition.".into());
    }
    Ok(Definition::Notebook {
        code,
        sql,
        lakehouse: lakehouse.unwrap_or_default(),
    })
}

fn json_part(kind: CodeKind, parts: Vec<(String, String)>) -> Result<Definition, String> {
    let filename = kind.path();
    parts
        .into_iter()
        .find(|(p, _)| {
            p.rsplit('/')
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case(filename))
        })
        .map(|(_, text)| Definition::Json(text))
        .ok_or_else(|| format!("Definition omitted {filename}."))
}

async fn definition(
    token: &str,
    workspace: &str,
    id: &str,
    kind: CodeKind,
) -> Result<Definition, String> {
    let fetch =
        |format| rest::fetch_fabric_definition_parts(token, workspace, kind.resource(), id, format);
    if kind != CodeKind::Notebook {
        return json_part(kind, fetch(None).await?);
    }
    match fetch(Some("ipynb")).await.and_then(notebook) {
        Ok(contents) => Ok(contents),
        // A source-format notebook can reject the requested representation.
        // Do not repeat a throttled, timed out or unauthorized request.
        Err(first)
            if first.contains("HTTP 400")
                || first.contains("HTTP 415")
                || first.contains("Missing notebook code") =>
        {
            fetch(None)
                .await
                .and_then(notebook)
                .map_err(|second| format!("{first} Fallback: {second}"))
        }
        Err(err) => Err(err),
    }
}

pub async fn script(
    p: &ConnectionProfile,
    database: &str,
    name: &str,
    kind: &str,
    item_id: Option<&str>,
) -> Result<String, String> {
    let kind = CodeKind::parse(kind).ok_or("Unsupported Fabric definition type.")?;
    let inv = inventory(p, &[database.to_owned()])
        .await?
        .ok_or("Fabric sign-in required.")?;
    let mut candidates = inv.items.iter().filter(|i| {
        CodeKind::parse(&i.item_type) == Some(kind)
            && item_id.map_or_else(
                || i.display_name.eq_ignore_ascii_case(name.trim()),
                |id| i.id.eq_ignore_ascii_case(id),
            )
    });
    let item = candidates
        .next()
        .ok_or("Fabric item unavailable. Refresh the workspace.")?;
    if candidates.next().is_some() {
        return Err("Ambiguous Fabric item name. Refresh and select the item by ID.".into());
    }
    match definition(&inv.token, &inv.id, &item.id, kind).await? {
        Definition::Notebook { code, sql, .. } => Ok(notebook_preview(&code, &sql)),
        Definition::Json(text) => {
            let mut json: serde_json::Value =
                serde_json::from_str(&text).map_err(|_| "Invalid Fabric definition JSON.")?;
            activity::redact_definition(&mut json);
            serde_json::to_string_pretty(&json).map_err(|e| e.to_string())
        }
    }
}

fn notebook_preview(code: &str, sql: &[String]) -> String {
    let mut preview = code.to_owned();
    for cell in sql {
        preview.push_str("\n# %%sql\n");
        preview.push_str(cell);
        preview.push('\n');
    }
    upstream_lineage::redact_script_secrets(&preview)
}

pub(crate) fn is_database(item_type: &str) -> bool {
    matches!(
        item_type.to_ascii_lowercase().as_str(),
        "lakehouse" | "warehouse" | "sqldatabase" | "mirroreddatabase" | "sqlendpoint"
    )
}

struct Catalog<'a> {
    workspace: &'a str,
    databases: HashMap<String, String>,
    // Resolve display-name references only when unique in this workspace.
    aliases: HashMap<String, Option<String>>,
    ids: HashSet<String>,
}

impl<'a> Catalog<'a> {
    fn new(workspace: &'a str, items: &[Item]) -> Self {
        let mut cat = Self {
            workspace,
            databases: HashMap::new(),
            aliases: HashMap::new(),
            ids: HashSet::new(),
        };
        for i in items {
            if let Some(kind) = CodeKind::parse(&i.item_type) {
                cat.ids.insert(kind.node_id(workspace, &i.id));
                let alias = kind.node_id(workspace, &i.display_name);
                cat.aliases
                    .entry(alias)
                    .and_modify(|v| *v = None)
                    .or_insert_with(|| Some(kind.node_id(workspace, &i.id)));
            } else if is_database(&i.item_type) {
                cat.databases
                    .insert(i.id.to_ascii_lowercase(), i.display_name.clone());
            }
        }
        cat
    }

    fn parse(&self, item: &Item, kind: CodeKind, def: Definition) -> Result<Lineage, String> {
        let name = &item.display_name;
        let id = kind.node_id(self.workspace, &item.id);
        let mut graph = match def {
            Definition::Notebook {
                code,
                sql,
                lakehouse,
            } => {
                let parsed = parser::parse_python_or_notebook_code(&code, &sql);
                let calls = parsed.called_artifacts.clone();
                let snippet = notebook_preview(&code, &sql);
                let (mut nodes, mut edges) = parser::materialize_code_lineage(
                    id.clone(),
                    name.clone(),
                    "FABRIC NOTEBOOK".into(),
                    "fabric".into(),
                    snippet.clone(),
                    parsed,
                    &lakehouse,
                );
                // Config-driven notebooks yield one virtual node per mapping. Keep
                // the real item too so pipeline calls and Explorer focus have an endpoint.
                if !nodes.iter().any(|n| n.id == id) {
                    for task in nodes.iter().filter(|n| n.stage == "upstream_code") {
                        edges.push(activity::call(&id, &task.id, "runs mapping"));
                    }
                    let mut parent = code_node(&id, name, "FABRIC NOTEBOOK");
                    parent.detail_code = snippet.chars().take(12_000).collect();
                    nodes.push(parent);
                }
                for called in calls {
                    let alias = CodeKind::Notebook.node_id(self.workspace, &called);
                    if alias != id && self.aliases.get(&alias).and_then(Option::as_ref) != Some(&id)
                    {
                        // Resolve with the same ID-first rules used for pipelines. The graph
                        // builder reports unresolvable calls without inventing a target node.
                        edges.push(activity::call(&id, &alias, "runs notebook"));
                    }
                }
                Lineage {
                    nodes,
                    edges,
                    ..Default::default()
                }
            }
            Definition::Json(json) if kind == CodeKind::CopyJob => {
                activity::parse_copy_job(name, &id, &json, &self.databases)?
            }
            Definition::Json(json) => {
                activity::parse_pipeline(name, &id, self.workspace, &json, &self.databases)?
            }
        };
        for edge in &mut graph.edges {
            if edge.edge_type == "code_calls_code" && !self.ids.contains(&edge.to_id) {
                if let Some(Some(target)) = self.aliases.get(&edge.to_id) {
                    edge.to_id = target.clone();
                }
            }
        }
        Ok(graph)
    }
}

fn code_node(id: &str, name: &str, subtitle: &str) -> Node {
    Node {
        id: id.into(),
        stage: "upstream_code".into(),
        label: name.into(),
        subtitle: subtitle.into(),
        engine: "fabric".into(),
        detail_code: String::new(),
        description: String::new(),
        metadata: Vec::new(),
    }
}

type WorkspaceKey = (String, String);
type Snapshot = Vec<(String, String, String)>;
#[derive(Default)]
struct WorkspaceCache {
    generation: u64,
    entries: HashMap<WorkspaceKey, (Snapshot, Instant, Lineage)>,
}
static CACHE: Lazy<Mutex<WorkspaceCache>> = Lazy::new(|| Mutex::new(WorkspaceCache::default()));

pub(crate) fn clear_cache() {
    if let Ok(mut cache) = CACHE.lock() {
        cache.generation = cache.generation.wrapping_add(1);
        cache.entries.clear();
    }
}

async fn scan<F, Fut>(inv: &Inventory, pending: usize, fetch: F) -> Lineage
where
    F: Fn(Item, CodeKind) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<Definition, String>> + Send,
{
    let catalog = Catalog::new(&inv.id, &inv.items);
    let work: Vec<(Item, CodeKind)> = inv
        .items
        .iter()
        .filter_map(|item| CodeKind::parse(&item.item_type).map(|kind| (item.clone(), kind)))
        .collect();
    // A slow operation must not hold the other request slots idle. Parse on
    // completion and restore inventory order for stable node IDs and warnings.
    let catalog = &catalog;
    let mut completed = stream::iter(work.into_iter().enumerate())
        .map(|(position, (item, kind))| {
            let result = fetch(item.clone(), kind);
            async move {
                let parsed = result.await.and_then(|def| catalog.parse(&item, kind, def));
                (position, item, kind, parsed)
            }
        })
        .buffer_unordered(pending)
        .collect::<Vec<_>>()
        .await;
    completed.sort_unstable_by_key(|entry| entry.0);
    let mut graph = Lineage::default();
    let mut failures = 0;
    let mut first_error = None;
    for (_, item, kind, result) in completed {
        match result {
            Ok(mut parsed) => {
                if let Some(n) = parsed
                    .nodes
                    .iter_mut()
                    .find(|n| n.id == kind.node_id(&inv.id, &item.id))
                {
                    n.subtitle.push_str(&format!(" · {}", inv.label));
                }
                graph.nodes.extend(parsed.nodes);
                graph.edges.extend(parsed.edges);
                graph.columns.extend(parsed.columns);
                graph.warnings.extend(parsed.warnings);
            }
            Err(err) => {
                failures += 1;
                first_error.get_or_insert_with(|| {
                    format!("{} '{}': {}", item.item_type, item.display_name, err)
                });
                let mut node = code_node(
                    &kind.node_id(&inv.id, &item.id),
                    &item.display_name,
                    &format!("FABRIC {} · definition unavailable", item.item_type),
                );
                node.description = activity::UNAVAILABLE_DESCRIPTION.into();
                graph.nodes.push(node);
            }
        }
    }
    if let Some(error) = first_error {
        graph.warnings.push(format!("Fabric workspace '{}': {failures} definition(s) unavailable. Lineage is incomplete. First failure: {error}",inv.label));
    }
    graph
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OneLakeTarget {
    pub workspace: uuid::Uuid,
    pub lakehouse: uuid::Uuid,
}

impl Inventory {
    fn lakehouse(&self, database: &str) -> Option<OneLakeTarget> {
        let mut candidates = self.items.iter().filter(|item| {
            item.item_type.eq_ignore_ascii_case("Lakehouse")
                && item.display_name.eq_ignore_ascii_case(database.trim())
        });
        let first = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        Some(OneLakeTarget {
            workspace: self.id.parse().ok()?,
            lakehouse: first.id.parse().ok()?,
        })
    }
}

pub(crate) async fn lakehouse_target(
    p: &ConnectionProfile,
    database: &str,
) -> Result<Option<OneLakeTarget>, String> {
    Ok(inventory(p, &[database.to_owned()])
        .await?
        .and_then(|inv| inv.lakehouse(database)))
}

pub(crate) async fn collect(
    p: &ConnectionProfile,
    database: &str,
    seen: &mut HashSet<WorkspaceKey>,
) -> (Lineage, Option<OneLakeTarget>) {
    let generation = CACHE.lock().ok().map(|cache| cache.generation);
    let inv = match inventory(p, &[database.to_owned()]).await {
        Ok(Some(inv)) => inv,
        Ok(None) => return (Lineage::default(), None),
        Err(err) => {
            return (
                Lineage {
                    warnings: vec![format!(
                        "Fabric workspace items skipped for '{}': {}",
                        p.name, err
                    )],
                    ..Default::default()
                },
                None,
            )
        }
    };
    // A single workspace may contain several attached SQL databases. Resolve
    // the matching Lakehouse before deduplicating workspace-level definitions.
    let target = inv.lakehouse(database);
    let identity =
        crate::entra_sso::shared_identity_key(&p.id, &p.group, &p.tenant_id, &p.username);
    let key = (identity, inv.id.to_ascii_lowercase());
    if !seen.insert(key.clone()) {
        return (Lineage::default(), target);
    }
    let mut fingerprint: Snapshot = inv
        .items
        .iter()
        .map(|item| {
            (
                item.id.clone(),
                item.item_type.clone(),
                item.display_name.clone(),
            )
        })
        .collect();
    fingerprint.sort();
    if let Ok(cache) = CACHE.lock() {
        if let Some((items, ts, graph)) = cache.entries.get(&key) {
            if items == &fingerprint && ts.elapsed() < Duration::from_secs(600) {
                return (graph.clone(), target);
            }
        }
    }
    let tok_owned = inv.token.clone();
    let wid_owned = inv.id.clone();
    // Pending operations are mostly timers on Fabric HTTP 202 responses.
    // fabric_http separately limits actual transfers to six across scans.
    let graph = scan(&inv, 64, move |item, kind| {
        let tok = tok_owned.clone();
        let wid = wid_owned.clone();
        async move { definition(&tok, &wid, &item.id, kind).await }
    })
    .await;
    if graph.warnings.is_empty() && !graph.nodes.is_empty() {
        if let Ok(mut cache) = CACHE.lock() {
            if Some(cache.generation) == generation {
                if cache.entries.len() >= 32 {
                    cache.entries.clear();
                }
                cache
                    .entries
                    .insert(key, (fingerprint, Instant::now(), graph.clone()));
            }
        }
    }
    (graph, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn item(kind: &str, name: &str, id: &str) -> Item {
        Item {
            item_type: kind.into(),
            id: id.into(),
            display_name: name.into(),
            description: String::new(),
        }
    }

    #[tokio::test]
    async fn fabric_inventory_carries_the_actual_entra_tenant_without_a_bearer_token() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let tenant = uuid::Uuid::new_v4().to_string();
        let claims = serde_json::json!({"tid": tenant, "preferred_username": "user@example.invalid"});
        let token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let mut profile = ConnectionProfile {
            engine: EngineKind::Fabric,
            auth_mode: AuthMode::EntraSso,
            ..Default::default()
        };
        let inventory = Inventory {
            id: uuid::Uuid::new_v4().to_string(),
            label: "Demo".into(),
            items: vec![],
            token: token.clone(),
        };
        let view = explorer_result(&profile, Ok(Some(inventory))).await.unwrap();
        let result = serde_json::to_value(view).unwrap();
        assert_eq!(result["model_identity"]["tenant_id"], tenant);
        assert_eq!(result["model_identity"]["username"], "user@example.invalid");
        assert!(!result.to_string().contains(&token));
        assert!(model_identity(&profile, "opaque").is_none());
        profile.auth_mode = AuthMode::AccessToken;
        assert!(model_identity(&profile, &token).is_none());
    }

    #[tokio::test]
    async fn explorer_does_not_open_another_login_without_an_active_primary_session() {
        for engine in [EngineKind::PowerBi, EngineKind::Fabric] {
            let profile = ConnectionProfile {
                id: uuid::Uuid::new_v4().to_string(),
                engine,
                host: "Example".into(),
                auth_mode: AuthMode::EntraSso,
                ..Default::default()
            };
            let view = explorer_workspace_items(&profile, &[], false)
                .await
                .unwrap();
            assert!(view.items.is_empty());
            assert!(view.notice.unwrap().contains("Connect Fabric"));
        }
    }

    #[tokio::test]
    async fn failed_fabric_inventory_keeps_powerbi_available_and_exposes_the_reason() {
        let profile = ConnectionProfile {
            id: uuid::Uuid::new_v4().to_string(),
            engine: EngineKind::PowerBi,
            auth_mode: AuthMode::EntraSso,
            ..Default::default()
        };
        for status in [401, 403, 429] {
            let message = format!("Fabric list returned HTTP {status}.");
            let view = explorer_result(&profile, Err(message.clone()))
                .await
                .unwrap();
            assert_eq!(view.notice, Some(message));
            assert!(view.items.is_empty());
        }
        let missing = explorer_result(&profile, Ok(None)).await.unwrap();
        assert!(missing.notice.unwrap().contains("HTTP 404"));
        let sql = ConnectionProfile {
            engine: EngineKind::Fabric,
            ..profile
        };
        assert!(explorer_result(&sql, Err("Ambiguous workspace".into()))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn malformed_explicit_workspace_never_falls_back_to_name_discovery() {
        let profile = ConnectionProfile {
            engine: EngineKind::Fabric,
            warehouse: "bad-id".into(),
            ..Default::default()
        };
        let result = inventory_with_token(&profile, &["Sales".into()], String::new()).await;
        assert!(result
            .err()
            .unwrap()
            .contains("Invalid Fabric workspace ID"));
    }

    #[test]
    fn onelake_requires_unique_lakehouse_ids_and_skips_warehouses() {
        let workspace = uuid::Uuid::new_v4();
        let lakehouse = uuid::Uuid::new_v4();
        let mut inv = Inventory {
            label: "Example".into(),
            id: workspace.to_string(),
            token: String::new(),
            items: vec![
                item("Lakehouse", "Landing", &lakehouse.to_string()),
                item("Warehouse", "Warehouse", &uuid::Uuid::new_v4().to_string()),
            ],
        };
        assert_eq!(
            inv.lakehouse("landing"),
            Some(OneLakeTarget {
                workspace,
                lakehouse
            })
        );
        assert_eq!(inv.lakehouse("Warehouse"), None);
        assert_eq!(inv.lakehouse("Other"), None);
        inv.items.push(item(
            "Lakehouse",
            "Landing",
            &uuid::Uuid::new_v4().to_string(),
        ));
        assert_eq!(inv.lakehouse("Landing"), None);
    }

    #[tokio::test]
    async fn scans_all_code_with_a_bounded_queue_and_preserves_partial_failures() {
        let mut items = vec![
            item("Report", "Summary", "r"),
            item("Lakehouse", "Landing", "l"),
        ];
        items.extend((0..163).map(|n| item("Notebook", "Shared name", &format!("n{n}"))));
        items.extend((0..51).map(|n| item("DataPipeline", "Load", &format!("p{n}"))));
        items.push(item("CopyJob", "Copy", "j"));
        let listed = objects("workspace", "Test", items.clone());
        assert_eq!(listed.len(), 217);
        assert_eq!(
            listed
                .iter()
                .filter_map(|i| i.lineage_id.as_deref())
                .collect::<HashSet<_>>()
                .len(),
            215
        );
        assert!(listed
            .iter()
            .filter(|i| i.kind == "FABRIC_ITEM")
            .all(|i| i.lineage_id.is_none()));
        let inv = Inventory {
            token: String::new(),
            id: "workspace".into(),
            label: "Test".into(),
            items,
        };
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let count = AtomicUsize::new(0);
        let graph = scan(&inv,6,|i,kind| {
            let (active,peak,count) = (&active,&peak,&count);
            async move {
                peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                active.fetch_sub(1, Ordering::SeqCst);
                count.fetch_add(1,Ordering::SeqCst);
                if i.id=="n47" { return Err("Denied".into()); }
                match kind {
                    CodeKind::Notebook => Ok(Definition::Notebook{code:String::new(),sql:vec![],lakehouse:String::new()}),
                    CodeKind::CopyJob => Ok(Definition::Json(json!({"activities":[]}).to_string())),
                    CodeKind::Pipeline => Ok(Definition::Json(json!({"properties":{"activities":[{"type":"TridentNotebook","typeProperties":{"notebookId":"n162"}}]}}).to_string())),
                }
            }
        }).await;
        assert_eq!(count.load(Ordering::SeqCst), 215);
        assert!((2..=6).contains(&peak.load(Ordering::SeqCst)));
        assert_eq!(graph.nodes.len(), 215);
        assert_eq!(graph.edges.len(), 51);
        assert!(graph
            .edges
            .iter()
            .all(|e| e.to_id == "code:fabric_notebook:workspace:n162"));
        assert!(graph
            .nodes
            .iter()
            .any(|n| n.id.ends_with(":n47") && n.subtitle.contains("unavailable")));
        assert!(graph
            .warnings
            .iter()
            .any(|w| w.contains("1 definition(s) unavailable")));
    }

    #[test]
    fn reference_resolution_preserves_service_ids_and_ambiguous_names() {
        let items = [
            item("Notebook", "Shared", "a"),
            item("Notebook", "Shared", "b"),
            item("Notebook", "a", "c"),
            item("Notebook", "Unique", "d"),
            item("DataPipeline", "root", "p"),
        ];
        let catalog = Catalog::new("ws", &items);
        let definition = json!({"activities":[
            {"type":"TridentNotebook","typeProperties":{"notebookId":"a"}},
            {"type":"TridentNotebook","typeProperties":{"notebook":{"referenceName":"Unique"}}},
            {"type":"TridentNotebook","typeProperties":{"notebook":{"referenceName":"Shared"}}},
            {"type":"TridentNotebook","typeProperties":{"workspaceId":"external","notebookId":"a"}}
        ]});
        let graph = catalog
            .parse(
                &items[4],
                CodeKind::Pipeline,
                Definition::Json(definition.to_string()),
            )
            .unwrap();
        let ids: Vec<_> = graph.edges.iter().map(|e| e.to_id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "code:fabric_notebook:ws:a",
                "code:fabric_notebook:ws:d",
                "code:fabric_notebook:ws:shared",
                "code:fabric_notebook:external:a"
            ]
        );
    }

    #[test]
    fn parses_only_source_cells_and_selects_the_definition_by_path() {
        let raw = json!({"cells":[{"cell_type":"code","source":["spark.table('dbo.Real')"],"outputs":[{"text":"synthetic_output"}]},
            {"cell_type":"markdown","source":["synthetic_markdown"]}]});
        let Definition::Notebook { code, sql, .. } =
            notebook(vec![("notebook-content.ipynb".into(), raw.to_string())]).unwrap()
        else {
            panic!()
        };
        let preview = notebook_preview(&code, &sql);
        assert!(preview.contains("dbo.Real"));
        assert!(!preview.contains("synthetic_output") && !preview.contains("synthetic_markdown"));
        assert!(notebook(vec![("notebook.ipynb".into(), "{".into())]).is_err());
        assert!(notebook(vec![(".platform".into(), "{}".into())]).is_err());
        let parts = vec![
            (".platform".into(), "{}".into()),
            ("sub/COPYJOB-CONTENT.JSON".into(), "data".into()),
        ];
        assert!(json_part(CodeKind::Pipeline, parts.clone()).is_err());
        assert!(
            matches!(json_part(CodeKind::CopyJob,parts),Ok(Definition::Json(text)) if text=="data")
        );
    }
}
