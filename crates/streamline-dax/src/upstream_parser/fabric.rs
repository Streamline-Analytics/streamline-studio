//! Parse Fabric activity definitions without executing expressions or loading data.
//! Copy jobs use activities[].properties, pipelines use properties.activities[].typeProperties.
use super::{
    extract_url_host, infer_saas_engine, sanitize_endpoint_for_display, slug_id,
    split_table_identifier, ExternalColumnLineageEdge, ExternalUpstreamEdge as Edge,
    ExternalUpstreamNode as Node, Value,
};
use crate::models::{E2eLineageEdge, E2eLineageNode, FabricCoverage, FabricCoverageGap};
use std::collections::{HashMap, HashSet};

pub const UNAVAILABLE_DESCRIPTION: &str = "Definition unavailable. Refresh the workspace to retry.";

/// REST item IDs have exactly four parts. Local files lack a workspace, and
/// per-activity / config virtual nodes have additional ID components.
fn is_workspace_item(id: &str) -> bool {
    let mut parts = id.split(':');
    parts.next() == Some("code")
        && matches!(
            parts.next(),
            Some("fabric_copy_job" | "fabric_notebook" | "fabric_pipeline")
        )
        && parts.next().is_some_and(|s| !s.is_empty())
        && parts.next().is_some_and(|s| !s.is_empty())
        && parts.next().is_none()
}

pub(crate) fn coverage(
    nodes: &HashMap<String, E2eLineageNode>,
    edges: &[E2eLineageEdge],
    unresolved_calls: usize,
) -> Option<FabricCoverage> {
    if !nodes.keys().any(|id| is_workspace_item(id)) {
        return None;
    }
    let mut result = FabricCoverage {
        unresolved_calls,
        ..Default::default()
    };
    let mut destinations = HashSet::new();
    let mut maintained = HashSet::new();
    let mut linked = HashSet::new();
    for edge in edges {
        linked.insert(edge.from_id.as_str());
        linked.insert(edge.to_id.as_str());
        if edge.edge_type == "code_maintains_table" {
            maintained.insert(edge.from_id.as_str());
        }
        if edge.edge_type == "code_writes_table"
            && edge.from_id.starts_with("code:fabric_copy_job:")
        {
            destinations.insert(edge.to_id.as_str());
        }
    }
    for (id, node) in nodes {
        if is_workspace_item(id) {
            result.total_items += 1;
            if node.description == UNAVAILABLE_DESCRIPTION {
                result
                    .gaps
                    .insert(id.clone(), FabricCoverageGap::DefinitionUnavailable);
                continue;
            }
            result.definitions_loaded += 1;
            if !linked.contains(id.as_str()) {
                result.unlinked_items += 1;
                result
                    .gaps
                    .insert(id.clone(), FabricCoverageGap::NoStaticLinks);
            }
        } else if destinations.contains(id.as_str()) {
            result.copy_destinations += 1;
            // Counts already exclude maintenance, inferred links and FK neighbors.
            if node.downstream_count == 0 {
                if maintained.contains(id.as_str()) {
                    result.maintenance_only += 1;
                    result
                        .gaps
                        .insert(id.clone(), FabricCoverageGap::MaintenanceOnly);
                } else {
                    result.no_consumer += 1;
                    result
                        .gaps
                        .insert(id.clone(), FabricCoverageGap::NoConsumer);
                }
            }
        }
    }
    Some(result)
}

#[derive(Clone, Default)]
pub struct Lineage {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub columns: Vec<ExternalColumnLineageEdge>,
    pub warnings: Vec<String>,
}

pub fn code_id(kind: &str, workspace: &str, id: &str) -> String {
    if workspace.is_empty() {
        format!("code:fabric_{}:{}", kind.to_ascii_lowercase(), slug_id(id))
    } else {
        format!("code:fabric_{kind}:{workspace}:{id}").to_ascii_lowercase()
    }
}

pub fn call(from: &str, to: &str, label: &str) -> Edge {
    Edge {
        from_id: from.to_owned(),
        to_id: to.to_owned(),
        edge_type: "code_calls_code".into(),
        label: label.into(),
        target_db: String::new(),
        target_schema: String::new(),
        target_table: String::new(),
    }
}

fn literal(v: &Value) -> Option<&str> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('@'))
}

fn code_node(
    id: &str,
    label: &str,
    subtitle: &str,
    detail_code: String,
    metadata: Vec<String>,
) -> Node {
    Node {
        id: id.into(),
        stage: "upstream_code".into(),
        label: label.into(),
        subtitle: subtitle.into(),
        engine: "fabric".into(),
        detail_code,
        description: String::new(),
        metadata,
    }
}

/// Keep credentials, signed URL parameters and authentication blocks out of code
/// previews and offline graph exports. Parse the original only for structural fields.
pub fn redact_definition(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (k, v) in fields {
                let key = k.to_ascii_lowercase().replace(['_', '-'], "");
                if [
                    "secret",
                    "password",
                    "token",
                    "apikey",
                    "authorization",
                    "credential",
                    "connectionstring",
                    "accesskey",
                    "privatekey",
                    "signature",
                    "sasuri",
                    "accountkey",
                ]
                .iter()
                .any(|s| key.contains(s))
                    || matches!(
                        key.as_str(),
                        "headers" | "authentication" | "pwd" | "sas" | "additionalheaders"
                    )
                {
                    *v = Value::String("[REDACTED]".into());
                } else {
                    redact_definition(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_definition),
        Value::String(s) if s.contains("://") => *s = sanitize_endpoint_for_display(s),
        _ => {}
    }
}

fn preview(mut root: Value) -> String {
    redact_definition(&mut root);
    serde_json::to_string_pretty(&root)
        .unwrap_or_default()
        .chars()
        .take(6000)
        .collect()
}

fn activities<'a>(array: &'a [Value], out: &mut Vec<&'a Value>) {
    for act in array {
        out.push(act);
        let props = &act["typeProperties"];
        for field in ["activities", "ifTrueActivities", "ifFalseActivities"] {
            if let Some(nested) = props[field].as_array() {
                activities(nested, out);
            }
        }
        if let Some(cases) = props["cases"].as_array() {
            for case in cases {
                if let Some(nested) = case["activities"].as_array() {
                    activities(nested, out);
                }
            }
        }
        if let Some(nested) = props["defaultActivities"].as_array() {
            activities(nested, out);
        }
    }
}

fn invocation(props: &Value, kind: &str, workspace: &str) -> Option<Edge> {
    let (target, reference, label) = match kind {
        "TridentNotebook" | "SynapseNotebook" | "Notebook" => (
            "NOTEBOOK",
            literal(&props["notebookId"])
                .or_else(|| literal(&props["notebook"]["referenceName"]))?,
            "runs notebook",
        ),
        "InvokePipeline" | "ExecutePipeline" | "InvokeDataPipeline" => (
            "PIPELINE",
            literal(&props["pipelineId"])
                .or_else(|| literal(&props["pipeline"]["referenceName"]))?,
            "runs pipeline",
        ),
        "InvokeCopyJob" | "CopyJob" => (
            "COPY_JOB",
            literal(&props["copyJobId"]).or_else(|| literal(&props["copyJob"]["referenceName"]))?,
            "runs copy job",
        ),
        _ => return None,
    };
    // Do not silently bind a dynamic workspace expression to a same-named local item.
    let ws = if workspace.is_empty() || props["workspaceId"].is_null() {
        workspace
    } else {
        literal(&props["workspaceId"])?
    };
    Some(call("", &code_id(target, ws, reference), label))
}

fn dataset_table(settings: &Value) -> Option<(String, String, String)> {
    let ds = &settings["datasetSettings"];
    let ds = if ds["typeProperties"].is_object() {
        &ds["typeProperties"]
    } else {
        ds
    };
    let name = literal(&ds["table"])
        .or_else(|| literal(&ds["tableName"]))
        .or_else(|| literal(&settings["tableName"]))?;
    let (db, sch, tbl) = split_table_identifier(name).or_else(|| {
        // A literal dataset field can legally include spaces and non-ASCII identifiers.
        (!name.contains([';', '\n', '\r', '=']) && name.len() <= 256)
            .then(|| (String::new(), String::new(), name.to_owned()))
    })?;
    Some((
        literal(&ds["database"]).map(String::from).unwrap_or(db),
        literal(&ds["schema"]).map(String::from).unwrap_or(sch),
        tbl,
    ))
}

fn database(settings: &Value, databases: &HashMap<String, String>) -> Option<String> {
    let props = &settings["connectionSettings"]["typeProperties"];
    let props = if props.is_object() {
        props
    } else {
        &settings["datasetSettings"]["linkedService"]["properties"]["typeProperties"]
    };
    if let Some(id) = literal(&props["artifactId"]) {
        // Preserve an unknown/cross-workspace artifact as its own database, never
        // conflate it with an unqualified table in an attached Lakehouse.
        return Some(
            databases
                .get(&id.to_ascii_lowercase())
                .cloned()
                .unwrap_or_else(|| id.to_owned()),
        );
    }
    literal(&props["database"]).map(String::from)
}

/// Each transfer has an isolated source and target. A shared job node calls these
/// tasks so a trace from a single destination never fans out through sibling sources.
fn transfer(
    graph: &mut Lineage,
    id: &str,
    props: &Value,
    defaults: &Value,
    databases: &HashMap<String, String>,
    label: &str,
) {
    let src = &props["source"];
    let dst = if props["destination"].is_object() {
        &props["destination"]
    } else {
        &props["sink"]
    };
    let source_defaults = if defaults["source"].is_object() {
        &defaults["source"]
    } else {
        src
    };
    let destination_defaults = if defaults["destination"].is_object() {
        &defaults["destination"]
    } else {
        dst
    };
    let src_type = literal(&source_defaults["type"])
        .unwrap_or("ExternalSource")
        .trim_end_matches("Source");
    let source = dataset_table(src);
    let source_db = database(source_defaults, databases);
    let mut source_id = String::new();
    let mut source_table = None;
    if src_type.to_ascii_lowercase().starts_with("lakehouse")
        || src_type.to_ascii_lowercase().contains("warehouse")
    {
        if let Some((db, sch, tbl)) = &source {
            let mut edge = call("", id, "reads");
            edge.edge_type = "code_reads_table".into();
            edge.target_db = source_db.clone().unwrap_or_else(|| db.clone());
            edge.target_schema = sch.clone();
            edge.target_table = tbl.clone();
            source_table = Some((edge.target_db.clone(), sch.clone(), tbl.clone()));
            graph.edges.push(edge);
        }
    }
    if source_table.is_none() {
        let src_label = match source {
            Some((_, sch, tbl)) if !sch.is_empty() => format!("{src_type} · {sch}.{tbl}"),
            Some((_, _, tbl)) => format!("{src_type} · {tbl}"),
            None => src_type.to_string(),
        };
        source_id = format!("src:fabric_copy:{id}");
        graph.nodes.push(Node {
            id: source_id.clone(),
            stage: "source_system".to_owned(),
            label: src_label,
            subtitle: format!("COPY SOURCE · {src_type}"),
            engine: "fabric".into(),
            detail_code: String::new(),
            description: String::new(),
            metadata: vec![format!("Activity: {label}")],
        });
        let mut edge = call(&source_id, id, "Copy source");
        edge.edge_type = "source_to_code".into();
        graph.edges.push(edge);
    }
    if let Some((db, sch, tbl)) = dataset_table(dst) {
        let db = database(destination_defaults, databases).unwrap_or(db);
        let mut edge = call(id, "", "Copy sink");
        edge.edge_type = "code_writes_table".into();
        edge.target_db = db.clone();
        edge.target_schema = sch.clone();
        edge.target_table = tbl.clone();
        graph.edges.push(edge);
        if let Some(mappings) = props["translator"]["mappings"].as_array() {
            let (sdb, ssch, stbl) =
                source_table.unwrap_or((String::new(), String::new(), source_id));
            for m in mappings {
                let Some(src) = literal(&m["source"]["name"]) else {
                    continue;
                };
                let Some(dest) =
                    literal(&m["destination"]["name"]).or_else(|| literal(&m["sink"]["name"]))
                else {
                    continue;
                };
                graph.columns.push(ExternalColumnLineageEdge {
                    source_db: sdb.clone(),
                    source_schema: ssch.clone(),
                    source_table: stbl.clone(),
                    source_column: src.into(),
                    target_db: db.clone(),
                    target_schema: sch.clone(),
                    target_table: tbl.clone(),
                    target_column: dest.into(),
                    transform: "Fabric Copy".into(),
                });
            }
        }
    } else if !dst["datasetSettings"]["table"].is_null()
        || !dst["datasetSettings"]["typeProperties"]["table"].is_null()
    {
        graph.warnings.push(format!(
            "Could not resolve the dynamic destination of '{label}'."
        ));
    }
}

pub fn parse_copy_job(
    name: &str,
    id: &str,
    json: &str,
    databases: &HashMap<String, String>,
) -> Result<Lineage, String> {
    let root: Value = serde_json::from_str(json).map_err(|_| "Invalid Fabric Copy Job JSON.")?;
    let acts = root["activities"]
        .as_array()
        .ok_or("Missing Copy Job activities.")?;
    let mut graph = Lineage::default();
    let count = acts.len();
    for (idx, act) in acts.iter().enumerate() {
        let props = &act["properties"];
        if !props["source"].is_object() || !props["destination"].is_object() {
            graph.warnings.push(format!(
                "Copy Job '{name}' has an incomplete mapping at position {}.",
                idx + 1
            ));
            continue;
        }
        let task = if count > 1 {
            let task = format!(
                "{id}:mapping:{}",
                literal(&act["id"])
                    .map(str::to_owned)
                    .unwrap_or_else(|| idx.to_string())
            );
            let dest = dataset_table(&props["destination"])
                .map(|(_, schema, tbl)| {
                    if schema.is_empty() {
                        tbl
                    } else {
                        format!("{schema}.{tbl}")
                    }
                })
                .unwrap_or_else(|| format!("Mapping {}", idx + 1));
            graph.nodes.push(code_node(
                &task,
                &format!("{name} [{dest}]"),
                "FABRIC COPY MAPPING",
                String::new(),
                vec![format!("Copy Job: {name}")],
            ));
            graph.edges.push(call(id, &task, "copies"));
            task
        } else {
            id.to_owned()
        };
        transfer(
            &mut graph,
            &task,
            props,
            &root["properties"],
            databases,
            name,
        );
    }
    graph.nodes.push(code_node(
        id,
        name,
        &format!("FABRIC COPY JOB · {count} mappings"),
        preview(root),
        vec![],
    ));
    Ok(graph)
}

pub fn parse_pipeline(
    name: &str,
    id: &str,
    workspace: &str,
    json: &str,
    databases: &HashMap<String, String>,
) -> Result<Lineage, String> {
    let root: Value = serde_json::from_str(json).map_err(|_| "Invalid Fabric pipeline JSON.")?;
    let acts = root["properties"]["activities"]
        .as_array()
        .or_else(|| root["activities"].as_array())
        .ok_or("Missing pipeline activities.")?;
    let mut all = Vec::new();
    activities(acts, &mut all);
    let mut graph = Lineage::default();
    let mut summaries = Vec::new();
    let copies = all.iter().filter(|a| a["type"] == "Copy").count();
    for (idx, act) in all.iter().enumerate() {
        let aname = literal(&act["name"]).unwrap_or("Activity");
        let atype = literal(&act["type"]).unwrap_or("");
        let props = &act["typeProperties"];
        summaries.push(format!("{aname} ({atype})"));
        if let Some(mut edge) = invocation(props, atype, workspace) {
            edge.from_id = id.into();
            graph.edges.push(edge);
            continue;
        }
        match atype {
            "Copy" => {
                let task = if copies > 1 {
                    let task = format!("{id}:copy:{idx}");
                    graph.nodes.push(code_node(
                        &task,
                        &format!("{name} [{aname}]"),
                        "FABRIC COPY ACTIVITY",
                        String::new(),
                        vec![],
                    ));
                    graph.edges.push(call(id, &task, "copies"));
                    task
                } else {
                    id.to_owned()
                };
                transfer(&mut graph, &task, props, &Value::Null, databases, aname);
            }
            "WebActivity" | "WebHook" => {
                if let Some(url) = literal(&props["url"]) {
                    let safe = sanitize_endpoint_for_display(url);
                    let host = extract_url_host(&safe);
                    if !host.is_empty() {
                        let src_id = format!("src:web:{}", slug_id(&host));
                        graph.nodes.push(Node {
                            id: src_id.clone(),
                            stage: "source_system".into(),
                            label: host.clone(),
                            subtitle: "REST API · WebActivity".into(),
                            engine: infer_saas_engine(&host).into(),
                            detail_code: format!(
                                "-- Fabric WebActivity '{aname}'\n-- Endpoint: {safe}"
                            ),
                            description: String::new(),
                            metadata: vec![format!("Activity: {aname}")],
                        });
                        let mut edge = call(&src_id, id, "REST API");
                        edge.edge_type = "source_to_code".into();
                        graph.edges.push(edge);
                    }
                }
            }
            "SqlServerStoredProcedure" => {
                if let Some((db, sch, tbl)) =
                    literal(&props["storedProcedureName"]).and_then(split_table_identifier)
                {
                    let mut edge = call(id, "", "executes proc");
                    edge.edge_type = "code_writes_table".into();
                    edge.target_db = db;
                    edge.target_schema = sch;
                    edge.target_table = tbl;
                    graph.edges.push(edge);
                }
            }
            "TridentNotebook" | "SynapseNotebook" | "Notebook" | "InvokePipeline"
            | "ExecutePipeline" | "InvokeDataPipeline" | "InvokeCopyJob" | "CopyJob" => {
                graph.warnings.push(format!(
                    "Pipeline '{name}' has a dynamic or missing target for '{aname}'."
                ));
            }
            _ => {}
        }
    }
    graph.nodes.push(code_node(
        id,
        name,
        &format!("FABRIC DATA PIPELINE · {} activities", summaries.len()),
        preview(root),
        summaries,
    ));
    Ok(graph)
}

/// Identify configuration fields actually used in OPTIMIZE/VACUUM templates.
/// A string that happens to name a known table is insufficient evidence of a read.
pub(super) fn configured_maintenance(code: &str) -> Vec<(String, String, String)> {
    let lower = code.to_ascii_lowercase();
    if !lower.contains("optimize ") && !lower.contains("vacuum ") {
        return Vec::new();
    }
    let lines = || {
        code.lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
    };
    let mut keys = std::collections::BTreeSet::new();
    let mut bindings = HashMap::new();
    for line in lines() {
        if let Some((lhs, rhs)) = line.split_once('=') {
            let var = lhs.trim();
            if super::is_plausible_ident(var) && !rhs.starts_with('=') {
                bindings.remove(var);
                if let Some((_, key)) = rhs
                    .trim()
                    .strip_suffix(']')
                    .and_then(|s| s.rsplit_once('['))
                {
                    let key = key.trim().trim_matches(['"', '\'']);
                    if super::is_plausible_ident(key) && key.to_ascii_lowercase().contains("table")
                    {
                        bindings.insert(var, key);
                    }
                }
            }
        }
        let low = line.to_ascii_lowercase();
        for verb in ["optimize ", "vacuum "] {
            let Some((before, _)) = low.split_once(verb) else {
                continue;
            };
            if !before.trim_end().ends_with(['"', '\'']) {
                continue;
            }
            let Some((variable, _)) = line[before.len() + verb.len()..]
                .trim_start()
                .strip_prefix('{')
                .and_then(|s| s.split_once('}'))
            else {
                continue;
            };
            if let Some(key) = bindings.get(variable.trim()) {
                keys.insert(*key);
            }
        }
    }
    let mut tables = std::collections::BTreeSet::new();
    for key in keys {
        for quote in ['"', '\''] {
            let key_pattern = format!("{quote}{key}{quote}");
            for line in lines() {
                let Some((_, rest)) = line.split_once(&key_pattern) else {
                    continue;
                };
                let Some(value) = rest.trim_start().strip_prefix(':') else {
                    continue;
                };
                let value = value.trim_start();
                let value = value.strip_prefix(['f', 'F']).unwrap_or(value);
                let Some(q @ ('"' | '\'')) = value.chars().next() else {
                    continue;
                };
                let Some((raw, tail)) = value[1..].split_once(q) else {
                    continue;
                };
                if !tail.trim_start().starts_with([',', '}']) {
                    continue;
                }
                if let Some(table) = split_table_identifier(raw) {
                    tables.insert(table);
                }
            }
        }
    }
    tables.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_all_activity_names_when_the_definition_preview_is_shorter() {
        let activities: Vec<_> = (0..223)
            .map(|n| json!({"type":"Wait", "name":format!("Step {n}")}))
            .collect();
        let definition = json!({"properties":{"activities":activities}});
        let graph = parse_pipeline(
            "Test",
            "pipeline",
            "",
            &definition.to_string(),
            &HashMap::new(),
        )
        .unwrap();
        let pipeline = &graph.nodes[0];
        assert_eq!(pipeline.metadata.len(), 223);
        assert_eq!(pipeline.metadata[222], "Step 222 (Wait)");
    }

    #[test]
    fn pipeline_walks_control_flow_and_does_not_evaluate_dynamic_targets() {
        let json = json!({"properties":{"activities":[
            {"name":"loop","type":"ForEach","typeProperties":{"activities":[
                {"name":"if","type":"IfCondition","typeProperties":{
                    "ifTrueActivities":[{"type":"TridentNotebook","typeProperties":{"workspaceId":"OTHER","notebookId":"N"}}],
                    "ifFalseActivities":[{"type":"InvokePipeline","typeProperties":{"pipelineId":"P"}}]
                }},
                {"name":"switch","type":"Switch","typeProperties":{
                    "cases":[{"activities":[{"type":"InvokeCopyJob","typeProperties":{"copyJobId":"J"}}]}],
                    "defaultActivities":[{"type":"ExecutePipeline","typeProperties":{"pipeline":{"referenceName":"By name"}}}]
                }}
            ]}},
            {"type":"Until","typeProperties":{"activities":[
                {"type":"Notebook","typeProperties":{"notebookId":"@variables('id')"}},
                {"type":"TridentNotebook","typeProperties":{"notebookId":"N","workspaceId":{"value":"@pipeline()"}}}
            ]}}
        ]}});
        let graph =
            parse_pipeline("Load", "parent", "W", &json.to_string(), &HashMap::new()).unwrap();
        assert_eq!(graph.warnings.len(), 2);
        assert_eq!(graph.nodes.len(), 1);
        let calls: Vec<_> = graph
            .edges
            .iter()
            .map(|e| {
                assert_eq!(e.from_id, "parent");
                assert_eq!(e.edge_type, "code_calls_code");
                e.to_id.as_str()
            })
            .collect();
        assert_eq!(
            calls,
            [
                "code:fabric_notebook:other:n",
                "code:fabric_pipeline:w:p",
                "code:fabric_copy_job:w:j",
                "code:fabric_pipeline:w:by name"
            ]
        );
    }

    #[test]
    fn copy_job_maps_each_source_and_column_to_only_its_destination() {
        let activity = |schema: &str| {
            json!({"id":schema, "properties":{
                "source":{"datasetSettings":{"schema":"input","table":schema}},
                "destination":{"datasetSettings":{"schema":schema,"table":"Orders"}},
                "translator":{"mappings":[{"source":{"name":"Number"},"destination":{"name":"Id"}}]}
            }})
        };
        let json = json!({
            "properties":{
                "source":{"type":"SqlServerSource","connectionSettings":{"password":"synthetic_marker"}},
                "destination":{"type":"LakehouseTableDestination","connectionSettings":{"typeProperties":{"artifactId":"LH"}}}
            },
            "activities":[activity("current"),activity("history")]
        });
        let id = code_id("COPY_JOB", "ws", "job");
        let graph = parse_copy_job(
            "Orders",
            &id,
            &json.to_string(),
            &HashMap::from([("lh".into(), "Landing".into())]),
        )
        .unwrap();
        assert!(graph.warnings.is_empty());
        assert_eq!(graph.columns.len(), 2);
        assert_eq!(graph.edges.len(), 6);
        assert!(graph
            .nodes
            .iter()
            .all(|n| !n.detail_code.contains("synthetic_marker")));
        for c in &graph.columns {
            assert_eq!(
                (c.source_column.as_str(), c.target_column.as_str()),
                ("Number", "Id")
            );
            assert_eq!(
                (c.target_db.as_str(), c.target_table.as_str()),
                ("Landing", "Orders")
            );
            let edge = graph
                .edges
                .iter()
                .find(|e| e.from_id == c.source_table)
                .unwrap();
            let task = &edge.to_id;
            assert!(graph
                .edges
                .iter()
                .any(|e| e.from_id == id && &e.to_id == task));
            let sinks: Vec<_> = graph.edges.iter().filter(|e| &e.from_id == task).collect();
            assert_eq!(sinks.len(), 1);
            assert_eq!(sinks[0].target_schema, c.target_schema);
            assert!(task.ends_with(&c.target_schema));
        }
    }

    #[test]
    fn pipeline_copy_uses_linked_service_and_never_maps_dynamic_table() {
        let dataset = |table: Value| {
            json!({"type":"LakehouseTableSource", "datasetSettings":{
                "linkedService":{"properties":{"typeProperties":{"artifactId":"unknownLake"}}},
                "typeProperties":{"schema":"src","table":table}
            }})
        };
        let json = json!({"activities":[{"type":"Copy","typeProperties":{
            "source":dataset(json!("Input")), "sink":dataset(json!("@pipeline().parameters.table")),
            "translator":{"mappings":[{"source":{"name":"x"},"sink":{"name":"y"}}]}
        }}]});
        let graph = parse_pipeline("P", "p", "ws", &json.to_string(), &HashMap::new()).unwrap();
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].target_db, "unknownLake");
        assert_eq!(graph.edges[0].edge_type, "code_reads_table");
        assert!(graph.columns.is_empty());
        assert_eq!(graph.warnings.len(), 1);
        assert!(parse_pipeline("P", "p", "ws", "{}", &HashMap::new()).is_err());
        assert!(parse_copy_job("J", "j", "invalid", &HashMap::new()).is_err());
    }

    #[test]
    fn definition_preview_scrubs_nested_secrets_and_url_parameters() {
        let mut v = json!({"activities":[{"authentication":{"value":"synthetic_marker"},
            "url":"https://example.invalid/path?sig=synthetic_marker",
            "api-key":"synthetic_marker", "headers":{"x":"synthetic_marker"},
            "connectionString":"synthetic_marker","name":"Public name"}]});
        redact_definition(&mut v);
        assert!(!v.to_string().contains("synthetic_marker"));
        assert_eq!(v["activities"][0]["name"], "Public name");
    }

    #[test]
    fn fabric_table_edges_respect_explicit_default_schemas() {
        use crate::{e2e_lineage::build_e2e_lineage_v2, models::ExternalSqlNode};
        let archive = ExternalSqlNode {
            id: "dw:archive.orders".into(),
            schema: "archive".into(),
            name: "Orders".into(),
            database: "dw".into(),
            kind: "TABLE".into(),
            engine: "fabric".into(),
            columns: vec!["Id".into()],
            ddl: String::new(),
        };
        for schema in ["dbo", "public"] {
            let def = json!({"properties":{"destination":{"connectionSettings":{"typeProperties":{"database":"dw"}}}},
                "activities":[{"properties":{"source":{},"destination":{"datasetSettings":{"schema":schema,"table":"Orders"}},
                "translator":{"mappings":[{"source":{"name":"key"},"destination":{"name":"Id"}}]}}}]});
            let job = parse_copy_job("Load", "job", &def.to_string(), &HashMap::new()).unwrap();
            let graph = build_e2e_lineage_v2(
                &[],
                None,
                &HashMap::new(),
                &[],
                std::slice::from_ref(&archive),
                &[],
                &job.nodes,
                &job.edges,
                &job.columns,
                None,
                None,
                None,
            );
            let edge = graph
                .edges
                .iter()
                .find(|e| e.edge_type == "code_writes_table")
                .unwrap();
            assert_eq!(edge.to_id, format!("sql:dw:{schema}.orders"));
            let reference = graph.nodes.iter().find(|n| n.id == edge.to_id).unwrap();
            assert!(reference.sql_reference_only);
            assert_eq!(reference.sql_database, "dw");
            let loaded = graph.nodes.iter().find(|n| n.id == "sql:dw:archive.orders").unwrap();
            assert!(!loaded.sql_reference_only);
            assert_eq!(loaded.sql_database, "dw");
            assert_eq!(graph.column_lineage.len(), 1);
            assert_eq!(graph.column_lineage[0].to_node_id, edge.to_id);
        }
    }
    fn trace(lineage: &Lineage, focus: Option<&str>) -> crate::models::E2eLineageGraph {
        crate::e2e_lineage::build_e2e_lineage_v2(
            &[],
            None,
            &HashMap::new(),
            &[],
            &[],
            &[],
            &lineage.nodes,
            &lineage.edges,
            &lineage.columns,
            None,
            None,
            focus,
        )
    }

    #[test]
    fn coverage_counts_real_items_and_keeps_full_counts_when_focused() {
        let job = code_id("COPY_JOB", "workspace", "job");
        let act = |name: &str| {
            json!({"id": name, "properties": {
                "source": {"datasetSettings":{"table": name}},
                "destination": {"datasetSettings":{"schema":"dbo","table": name}}
            }})
        };
        let def = json!({"activities":[act("Orders"), act("Customers"), act("Invoices")]});
        let mut parsed = parse_copy_job("Copy", &job, &def.to_string(), &HashMap::new()).unwrap();
        let read_id = code_id("NOTEBOOK", "workspace", "consumer");
        for id in [&read_id, &code_id("NOTEBOOK", "workspace", "isolated")] {
            parsed.nodes.push(code_node(
                id,
                "Transform",
                "Notebook",
                String::new(),
                vec![],
            ));
        }
        let missing = code_id("PIPELINE", "workspace", "missing");
        let mut stub = code_node(&missing, "Unknown", "Pipeline", String::new(), vec![]);
        stub.description = UNAVAILABLE_DESCRIPTION.into();
        parsed.nodes.push(stub);
        for (table, kind) in [
            ("Orders", "code_reads_table"),
            ("Customers", "code_maintains_table"),
        ] {
            let mut edge = call("", &read_id, "input");
            edge.edge_type = kind.into();
            edge.target_schema = "dbo".into();
            edge.target_table = table.into();
            parsed.edges.push(edge);
        }
        let graph = trace(&parsed, None);
        let summary = graph.fabric_coverage.unwrap();
        assert_eq!((summary.definitions_loaded, summary.total_items), (3, 4));
        assert_eq!(summary.unlinked_items, 1);
        assert_eq!(summary.copy_destinations, 3);
        assert_eq!((summary.maintenance_only, summary.no_consumer), (1, 1));
        assert_eq!(summary.gaps.len(), 4);
        assert_eq!(
            summary.gaps[&missing],
            FabricCoverageGap::DefinitionUnavailable
        );
        let narrow = trace(&parsed, Some(&missing)).fabric_coverage.unwrap();
        assert_eq!(summary.summary(), narrow.summary());
        assert_eq!(narrow.gaps.len(), 1);
        assert!(narrow.gaps.contains_key(&missing));
    }

    #[test]
    fn focused_copy_job_keeps_inputs_but_focused_destination_excludes_siblings() {
        let act = |name: &str| {
            json!({"id":name,"properties":{
                "source":{"datasetSettings":{"table":name}},
                "destination":{"datasetSettings":{"schema":"landing","table":name}},
                "translator":{"mappings":[{"source":{"name":"k"},"destination":{"name":"id"}}]}
            }})
        };
        let def = json!({"properties":{"destination":{"connectionSettings":{"typeProperties":{"database":"dw"}}}},
            "activities":[act("Orders"),act("Customers")]});
        let mut job = parse_copy_job("Copy", "job", &def.to_string(), &HashMap::new()).unwrap();
        job.nodes.push(code_node(
            "pipeline",
            "Load",
            "PIPELINE",
            String::new(),
            vec![],
        ));
        job.edges.push(call("pipeline", "job", "runs copy job"));
        for focus in ["pipeline", "job"] {
            let full = trace(&job, Some(focus));
            assert_eq!(full.column_lineage.len(), 2);
            assert_eq!(
                full.nodes
                    .iter()
                    .filter(|n| n.stage == "source_system")
                    .count(),
                2
            );
        }
        let graph = trace(&job, Some("sql:dw:landing.orders"));
        assert_eq!(graph.column_lineage.len(), 1);
        assert!(graph.nodes.iter().any(|n| n.id == "pipeline"));
        assert!(!graph
            .nodes
            .iter()
            .any(|n| n.id.to_ascii_lowercase().contains("customers")));
    }

    #[test]
    fn keeps_complete_graph_and_late_focused_columns_on_large_catalogs() {
        let def = json!({"properties":{"destination":{"connectionSettings":{"typeProperties":{"database":"dw"}}}},
            "activities":[{"properties":{"source":{},"destination":{"datasetSettings":{"schema":"landing","table":"Orders"}},
            "translator":{"mappings":[{"source":{"name":"k"},"destination":{"name":"id"}}]}}}]});
        let mut job = parse_copy_job("Copy", "job", &def.to_string(), &HashMap::new()).unwrap();
        for n in 0..720 {
            job.nodes.push(code_node(
                &format!("code:fabric_notebook:test:{n}"),
                "Notebook",
                "NOTEBOOK",
                String::new(),
                vec![],
            ));
        }
        let first = job.columns[0].clone();
        for n in 1..50_010 {
            let mut column = first.clone();
            column.source_column = format!("Key{n}");
            column.target_column = format!("Id{n}");
            job.columns.push(column);
        }
        job.columns.push(first); // duplicate
        for focus in [None, Some("job")] {
            let graph = trace(&job, focus);
            assert_eq!(graph.nodes.len(), if focus.is_none() { 723 } else { 3 });
            assert_eq!(graph.column_lineage.len(), 50_010);
            assert!(graph
                .column_lineage
                .iter()
                .any(|c| c.to_column == "Id50009" && c.confidence == "exact"));
        }
    }

    #[test]
    fn maintenance_requires_an_operation_and_never_creates_a_data_dependency() {
        let config = r#"
items = [
    {"bronze_table":"raw.Orders","keys":["id"]},
    {"bronze_table":"raw.Customer","keys":["id"]},
    {"bronze_table":f"{dynamic}.Skip","keys":["id"]},
    # {"bronze_table":"raw.Comment","keys":[]},
]
for row in items:
    table_name = row["bronze_table"]
"#;
        assert!(configured_maintenance(config).is_empty());
        let code=format!("{config}    spark.sql(f\"OPTIMIZE {{table_name}}\")\n    spark.sql(f\"VACUUM {{table_name}}\")");
        let parsed = super::super::parse_python_or_notebook_code(&code, &[]);
        assert!(parsed.table_reads.is_empty());
        assert_eq!(parsed.maintenance_tables.len(), 2);
        let (nodes, edges) = super::super::materialize_code_lineage(
            "maint".into(),
            "Maintenance".into(),
            "NOTEBOOK".into(),
            "fabric".into(),
            code,
            parsed,
            "Lake",
        );
        let job = Lineage {
            nodes,
            edges,
            ..Default::default()
        };
        let full = trace(&job, None);
        assert_eq!(full.edges.len(), 2);
        assert!(full
            .edges
            .iter()
            .all(|e| e.edge_type == "code_maintains_table"));
        assert!(full
            .nodes
            .iter()
            .all(|n| n.upstream_count + n.downstream_count == 0));
        let scoped = trace(&job, Some("sql:lake:raw.orders"));
        assert_eq!(scoped.nodes.len(), 2);
        assert_eq!(scoped.upstream_count + scoped.downstream_count, 0);
    }
}
