//! Native Amazon Athena engine powered directly by `athena-odbc` (SigV4 + Glue + S3 CSV + Arrow Parquet UNLOAD).

use crate::models::*;
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use athena_odbc::arrow_engine::execute_to_arrow;
use athena_odbc::aws::{AthenaClient, GlueTableInfo};
use athena_odbc::config::{ConnectionConfig, ResultFetcherMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub(crate) fn build_config(profile: &ConnectionProfile, db_override: Option<&str>) -> Result<ConnectionConfig, String> {
    let mut cfg = ConnectionConfig::default();
    cfg.region = if profile.aws_region.trim().is_empty() {
        "ap-southeast-2".to_string()
    } else {
        profile.aws_region.trim().to_string()
    };
    cfg.catalog = if profile.catalog.trim().is_empty() {
        "AwsDataCatalog".to_string()
    } else {
        profile.catalog.trim().to_string()
    };
    cfg.schema = db_override
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if profile.database.trim().is_empty() {
                "default"
            } else {
                profile.database.trim()
            }
        })
        .to_string();
    if !profile.workgroup.trim().is_empty() {
        cfg.workgroup = Some(profile.workgroup.trim().to_string());
    }
    if !profile.s3_output_location.trim().is_empty() {
        cfg.s3_output_location = Some(profile.s3_output_location.trim().to_string());
    }
    match profile.auth_mode {
        AuthMode::AwsSso => {
            let sso_region = if profile.aws_sso_region.trim().is_empty() {
                &cfg.region
            } else {
                profile.aws_sso_region.trim()
            };
            let creds = crate::aws_sso::get_role_credentials(
                &profile.id,
                &profile.aws_sso_start_url,
                sso_region,
                &profile.aws_sso_account_id,
                &profile.aws_sso_role_name,
            )?;
            cfg.access_key_id = Some(creds.access_key_id);
            cfg.secret_access_key = Some(creds.secret_access_key);
            cfg.session_token = Some(creds.session_token);
        }
        AuthMode::AwsKeys => {
            if !profile.username.is_empty() {
                cfg.access_key_id = Some(profile.username.clone());
            }
            if !profile.password.is_empty() {
                cfg.secret_access_key = Some(profile.password.clone());
            }
            if !profile.access_token.is_empty() {
                cfg.session_token = Some(profile.access_token.clone());
            }
        }
        _ => {
            if !profile.aws_profile.trim().is_empty() {
                cfg.aws_profile = Some(profile.aws_profile.trim().to_string());
            }
        }
    }
    cfg.result_fetcher = match profile.result_fetcher.to_ascii_lowercase().as_str() {
        "parquet" | "arrow" | "unload" => ResultFetcherMode::Parquet,
        "api" | "getqueryresults" => ResultFetcherMode::Api,
        "s3" | "csv" => ResultFetcherMode::S3,
        _ => ResultFetcherMode::Auto,
    };
    Ok(cfg)
}

pub(crate) struct AwsSignedHeaders {
    pub amz_date: String,
    pub payload_hash: String,
    pub authorization: String,
    pub session_token: Option<String>,
}

pub(crate) struct AwsSigningContext {
    pub region: String,
    pub s3_output_location: Option<String>,
    creds: athena_odbc::sigv4::AwsCredentials,
}

impl AwsSigningContext {
    pub(crate) fn sign_request(
        &self,
        method: &str,
        host: &str,
        canonical_uri: &str,
        canonical_query: &str,
        service: &str,
        extra_headers: &[(&str, &str)],
        payload: &[u8],
    ) -> AwsSignedHeaders {
        let s = athena_odbc::sigv4::sign_request(
            &self.creds,
            method,
            host,
            canonical_uri,
            canonical_query,
            &self.region,
            service,
            extra_headers,
            payload,
        );
        AwsSignedHeaders {
            amz_date: s.amz_date,
            payload_hash: s.payload_hash,
            authorization: s.authorization,
            session_token: s.session_token,
        }
    }
}

/// Resolve live AWS SigV4 credentials SILENTLY for ALL auth modes (`AwsProfile`, `AwsSso`, `AwsKeys`)
/// so background AWS Glue & S3 lineage collectors never pop blocking browser windows when SSO is expired.
pub(crate) fn resolve_aws_signing_context(
    profile: &ConnectionProfile,
    db_override: Option<&str>,
) -> Result<AwsSigningContext, String> {
    let mut cfg = ConnectionConfig::default();
    cfg.region = if profile.aws_region.trim().is_empty() {
        "ap-southeast-2".to_string()
    } else {
        profile.aws_region.trim().to_ascii_lowercase()
    };
    cfg.catalog = if profile.catalog.trim().is_empty() {
        "AwsDataCatalog".to_string()
    } else {
        profile.catalog.trim().to_string()
    };
    cfg.schema = db_override
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if profile.database.trim().is_empty() {
                "default"
            } else {
                profile.database.trim()
            }
        })
        .to_string();
    if !profile.workgroup.trim().is_empty() {
        cfg.workgroup = Some(profile.workgroup.trim().to_string());
    }
    if !profile.s3_output_location.trim().is_empty() {
        cfg.s3_output_location = Some(profile.s3_output_location.trim().to_string());
    }
    match profile.auth_mode {
        AuthMode::AwsSso => {
            let sso_region = if profile.aws_sso_region.trim().is_empty() {
                &cfg.region
            } else {
                profile.aws_sso_region.trim()
            };
            let creds = crate::aws_sso::try_get_role_credentials_silent(
                &profile.id,
                sso_region,
                &profile.aws_sso_account_id,
                &profile.aws_sso_role_name,
            )?;
            cfg.access_key_id = Some(creds.access_key_id);
            cfg.secret_access_key = Some(creds.secret_access_key);
            cfg.session_token = Some(creds.session_token);
        }
        AuthMode::AwsKeys => {
            if !profile.username.is_empty() {
                cfg.access_key_id = Some(profile.username.clone());
            }
            if !profile.password.is_empty() {
                cfg.secret_access_key = Some(profile.password.clone());
            }
            if !profile.access_token.is_empty() {
                cfg.session_token = Some(profile.access_token.clone());
            }
        }
        _ => {
            if !profile.aws_profile.trim().is_empty() {
                cfg.aws_profile = Some(profile.aws_profile.trim().to_string());
            }
        }
    }
    let client = AthenaClient::connect(cfg)?;
    Ok(AwsSigningContext {
        region: client.config.region.trim().to_ascii_lowercase(),
        s3_output_location: client.config.s3_output_location.clone(),
        creds: client.creds,
    })
}

pub fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let cfg = build_config(profile, None)?;
    let client = AthenaClient::connect(cfg)?;
    client.validate_connection()?;
    Ok(format!(
        "Connected to Amazon Athena ({} / {})",
        client.config.region, client.config.catalog
    ))
}

pub fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let cfg = build_config(profile, None)?;
    let client = AthenaClient::connect(cfg)?;
    let mut dbs = client.glue_get_databases()?;
    dbs.sort();
    Ok(dbs)
}

pub fn list_objects(profile: &ConnectionProfile, database: &str) -> Result<Vec<ObjectItem>, String> {
    Ok(index_glue_tables(glue_tables(profile, database)?, None))
}

type GlueColumns = std::collections::HashMap<String, Vec<ColumnItem>>;

pub(crate) fn lineage_catalog(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<(Vec<ObjectItem>, GlueColumns), String> {
    let mut columns = GlueColumns::new();
    let items = index_glue_tables(glue_tables(profile, database)?, Some(&mut columns));
    Ok((items, columns))
}

fn glue_tables(profile: &ConnectionProfile, database: &str) -> Result<Vec<GlueTableInfo>, String> {
    let cfg = build_config(profile, Some(database))?;
    let client = AthenaClient::connect(cfg)?;
    client.glue_get_tables(database)
}

fn index_glue_tables(tables: Vec<GlueTableInfo>, mut columns: Option<&mut GlueColumns>) -> Vec<ObjectItem> {
    let mut items: Vec<ObjectItem> = tables
        .into_iter()
        .map(|t| {
            if let Some(cols) = &mut columns {
                let key = format!("{}.{}", t.database, t.name).to_ascii_lowercase();
                cols.insert(key, glue_columns(t.columns));
            }
            ObjectItem {
                schema: t.database,
                name: t.name,
                kind: t.table_type,
            }
        })
        .collect();
    items.sort_by(|a, b| a.kind.cmp(&b.kind).then(a.name.cmp(&b.name)));
    items
}

fn glue_columns(columns: Vec<(String, String, String)>) -> Vec<ColumnItem> {
    columns
        .into_iter()
        .map(|(name, data_type, _)| ColumnItem {
            name,
            data_type,
            nullable: true,
            is_primary_key: false,
        })
        .collect()
}

pub fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    for t in glue_tables(profile, database)? {
        if t.name.eq_ignore_ascii_case(table) {
            return Ok(glue_columns(t.columns));
        }
    }
    Ok(Vec::new())
}

pub fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    // Athena uses Trino quoting ("db"."view") for SHOW CREATE VIEW, and Hive backticks (`db`.`table`) for SHOW CREATE TABLE.
    let primary_sql = if kind == "VIEW" {
        format!(
            "SHOW CREATE VIEW \"{}\".\"{}\"",
            database.replace('"', "\"\""),
            name.replace('"', "\"\"")
        )
    } else {
        format!(
            "SHOW CREATE TABLE `{}`.`{}`",
            database.replace('`', "``"),
            name.replace('`', "``")
        )
    };
    let fallback_sql = if kind == "VIEW" {
        format!(
            "SHOW CREATE VIEW `{}`.`{}`",
            database.replace('`', "``"),
            name.replace('`', "``")
        )
    } else {
        format!(
            "SHOW CREATE TABLE \"{}\".\"{}\"",
            database.replace('"', "\"\""),
            name.replace('"', "\"\"")
        )
    };

    for sql in [primary_sql, fallback_sql] {
        if let Ok(res) = execute_query(profile, Some(database), &sql, 1000, false, false) {
            if let Some(rs) = res.result_sets.first() {
                let lines: Vec<String> = rs
                    .rows
                    .iter()
                    .filter_map(|r| r.first().and_then(|c| c.clone()))
                    .collect();
                if !lines.is_empty() {
                    return Ok(lines.join("\n"));
                }
            }
        }
    }

    // Final fallback: synthesize DDL from AWS Glue column metadata
    let cols = list_columns(profile, database, name).unwrap_or_default();
    if !cols.is_empty() {
        let defs: Vec<String> = cols
            .iter()
            .map(|c| format!("    `{}` {}", c.name, c.data_type))
            .collect();
        return Ok(format!(
            "-- Synthesized from AWS Glue catalog\nCREATE EXTERNAL TABLE `{}`.`{}` (\n{}\n);",
            database,
            name,
            defs.join(",\n")
        ));
    }

    Ok(format!("-- Could not retrieve DDL for {}.{}", database, name))
}

pub fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let t0 = Instant::now();
    let cfg = build_config(profile, database)?;
    let want_plan = estimated_plan || actual_plan;
    let prefer_parquet = !want_plan && cfg.result_fetcher == ResultFetcherMode::Parquet;
    let client = Arc::new(AthenaClient::connect(cfg)?);
    let cancel = Arc::new(AtomicBool::new(false));
    let max_keep = if want_plan || max_rows == 0 {
        100_000
    } else {
        max_rows
    };

    let effective_sql = if want_plan {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.to_ascii_uppercase().starts_with("EXPLAIN") {
            trimmed.to_string()
        } else if actual_plan {
            format!("EXPLAIN ANALYZE {}", trimmed)
        } else {
            format!("EXPLAIN (FORMAT JSON) {}", trimmed)
        }
    } else {
        sql.to_string()
    };

    let res = execute_to_arrow(client, &effective_sql, &cancel, 300, prefer_parquet)?;
    let schema = res.reader.schema();
    let columns: Vec<ColumnDef> = schema
        .fields()
        .iter()
        .map(|f| ColumnDef {
            name: f.name().clone(),
            data_type: format!("{:?}", f.data_type()),
        })
        .collect();

    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total_read: usize = 0;
    let mut truncated = false;
    let opts = FormatOptions::default();

    for batch_res in res.reader {
        let batch = batch_res.map_err(|e| format!("Arrow batch error: {}", e))?;
        let formatters: Vec<ArrayFormatter> = batch
            .columns()
            .iter()
            .map(|c| {
                ArrayFormatter::try_new(c.as_ref(), &opts)
                    .map_err(|e| format!("Arrow format error: {}", e))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let nrows = batch.num_rows();
        let ncols = batch.num_columns();
        for r in 0..nrows {
            total_read += 1;
            if rows.len() < max_keep {
                let mut row = Vec::with_capacity(ncols);
                for c in 0..ncols {
                    if batch.column(c).is_null(r) {
                        row.push(None);
                    } else {
                        row.push(Some(formatters[c].value(r).to_string()));
                    }
                }
                rows.push(row);
            } else {
                truncated = true;
            }
        }
    }

    let elapsed = t0.elapsed().as_millis() as u64;
    let s3_kb = res.metrics.s3_bytes_downloaded.load(Ordering::Relaxed) as f64 / 1024.0;
    let scanned_mb = res.metrics.data_scanned_bytes as f64 / (1024.0 * 1024.0);

    if want_plan {
        let joined: String = rows
            .iter()
            .filter_map(|r| r.first().and_then(|c| c.as_deref()))
            .collect::<Vec<_>>()
            .join("\n");
        let raw_plan = if actual_plan {
            joined
        } else {
            match (joined.find('{'), joined.rfind('}')) {
                (Some(s), Some(e)) if e >= s => joined[s..=e].to_string(),
                _ => joined,
            }
        };
        let plan_tree = if actual_plan {
            None
        } else {
            parse_athena_plan_json(&raw_plan)
        };
        let messages = vec![
            QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "Athena {} {} | Engine: {}ms | Data Scanned: {:.2} MB",
                    if actual_plan { "EXPLAIN ANALYZE" } else { "Estimated Plan" },
                    res.metrics.query_execution_id,
                    res.metrics.engine_ms,
                    scanned_mb
                ),
                line: None,
            },
            QueryMessage {
                level: "info".to_string(),
                text: format!("Completion time: {:.2}s", elapsed as f64 / 1000.0),
                line: None,
            },
        ];
        return Ok(QueryResultPayload {
            result_sets: Vec::new(),
            messages,
            execution_ms: elapsed,
            engine_ms: Some(res.metrics.engine_ms),
            data_scanned_bytes: Some(res.metrics.data_scanned_bytes),
            plan_xml: if raw_plan.trim().is_empty() {
                None
            } else {
                Some(raw_plan)
            },
            plan_tree,
            plan_mode: Some(if actual_plan { "actual" } else { "estimated" }.to_string()),
            missing_indexes: Vec::new(), server_timings: None, dax_plan: None,
        });
    }

    let messages = vec![
        QueryMessage {
            level: "info".to_string(),
            text: format!(
                "Athena Query {} [{}]: {} rows returned{} | Engine: {}ms | Scanned: {:.2} MB | S3 Transfer: {:.1} KB",
                res.metrics.query_execution_id,
                res.metrics.mode,
                total_read,
                if truncated {
                    format!(" (displaying first {})", max_keep)
                } else {
                    String::new()
                },
                res.metrics.engine_ms,
                scanned_mb,
                s3_kb
            ),
            line: None,
        },
        QueryMessage {
            level: "info".to_string(),
            text: format!("Completion time: {:.2}s", elapsed as f64 / 1000.0),
            line: None,
        },
    ];

    Ok(QueryResultPayload {
        result_sets: vec![ResultSetGrid {
            columns,
            rows,
            truncated,
            total_rows_read: total_read,
        }],
        messages,
        execution_ms: elapsed,
        engine_ms: Some(res.metrics.engine_ms),
        data_scanned_bytes: Some(res.metrics.data_scanned_bytes),
        plan_xml: None,
        plan_tree: None,
        plan_mode: None,
        missing_indexes: Vec::new(), server_timings: None, dax_plan: None,
    })
}

fn json_finite_f64(val: Option<&serde_json::Value>) -> f64 {
    match val {
        Some(v) => v
            .as_f64()
            .filter(|x| x.is_finite() && *x >= 0.0)
            .unwrap_or(0.0),
        None => 0.0,
    }
}

fn format_athena_table(raw: &str) -> String {
    // Trino formats Hive/Glue table identifiers like "awsdatacatalog:schema:table" or "catalog:schema:table[...]"
    let clean = raw.split('[').next().unwrap_or(raw).trim();
    let parts: Vec<&str> = clean.split(':').collect();
    if parts.len() >= 3 {
        format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        clean.to_string()
    }
}

fn parse_source_fragment_ids(raw: &str) -> Vec<String> {
    raw.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn build_athena_node(
    node: &serde_json::Value,
    fragments: &serde_json::Map<String, serde_json::Value>,
    visited_frags: &mut std::collections::HashSet<String>,
) -> PlanOperator {
    let id = node
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("0")
        .to_string();
    let name = node
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Operator")
        .to_string();

    let desc = node.get("descriptor").and_then(|v| v.as_object());

    // Extract object name (table) and secondary logical description
    let mut object_name: Option<String> = None;
    let mut logical_op = name.clone();

    if let Some(d) = desc {
        if let Some(tbl) = d.get("table").and_then(|v| v.as_str()) {
            object_name = Some(format_athena_table(tbl));
        }
        if name == "Limit" {
            if let Some(cnt) = d.get("count").and_then(|v| v.as_str()) {
                logical_op = format!("Limit ({})", cnt);
            }
        } else if name == "LocalExchange" || name == "Exchange" {
            if let Some(part) = d.get("partitioning").and_then(|v| v.as_str()) {
                logical_op = format!("Partition: {}", part);
            }
        } else if name.contains("Join") {
            if let Some(t) = d.get("type").and_then(|v| v.as_str()) {
                logical_op = format!("{} Join", t);
            } else if let Some(dist) = d.get("distribution").and_then(|v| v.as_str()) {
                logical_op = format!("Distribution: {}", dist);
            }
        } else if name == "Aggregate" {
            if let Some(t) = d.get("type").and_then(|v| v.as_str()) {
                logical_op = format!("Aggregate ({})", t);
            }
        } else if name == "RemoteSource" {
            if let Some(fids) = d.get("sourceFragmentIds").and_then(|v| v.as_str()) {
                logical_op = format!("Stage {}", fids);
            }
        } else if let Some(pred) = d.get("predicate").and_then(|v| v.as_str()) {
            let short = if pred.chars().count() > 42 {
                format!("{}...", pred.chars().take(42).collect::<String>())
            } else {
                pred.to_string()
            };
            logical_op = short;
        }
    }

    // Fallback detail line for join distribution if not already set
    if logical_op == name {
        if let Some(details) = node.get("details").and_then(|v| v.as_array()) {
            if let Some(first) = details.first().and_then(|v| v.as_str()) {
                if first.starts_with("Distribution:") || first.starts_with("Filter") {
                    logical_op = first.to_string();
                }
            }
        }
    }

    let mut est_rows = 0.0;
    let mut own_cost = 0.0;
    if let Some(est) = node
        .get("estimates")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
    {
        est_rows = json_finite_f64(est.get("outputRowCount"));
        let cpu = json_finite_f64(est.get("cpuCost"));
        let mem = json_finite_f64(est.get("memoryCost"));
        let net = json_finite_f64(est.get("networkCost"));
        own_cost = cpu + mem + net;
    }

    let mut children: Vec<PlanOperator> = Vec::new();
    if let Some(arr) = node.get("children").and_then(|v| v.as_array()) {
        for ch in arr {
            children.push(build_athena_node(ch, fragments, visited_frags));
        }
    }

    // Stitch RemoteSource nodes directly to their target distributed fragment(s)
    if name == "RemoteSource" {
        if let Some(fids_raw) = desc
            .and_then(|d| d.get("sourceFragmentIds"))
            .and_then(|v| v.as_str())
        {
            for fid in parse_source_fragment_ids(fids_raw) {
                if visited_frags.insert(fid.clone()) {
                    if let Some(frag_root) = fragments.get(&fid) {
                        children.push(build_athena_node(frag_root, fragments, visited_frags));
                    }
                }
            }
        }
    }

    PlanOperator {
        id,
        physical_op: name,
        logical_op,
        estimated_cost_pct: own_cost, // temporarily store raw own cost; normalized below
        subtree_cost: own_cost,
        estimated_rows: est_rows,
        actual_rows: None,
        actual_elapsed_ms: None,
        actual_cpu_ms: None,
        object_name,
        children,
    }
}

fn sum_costs(op: &PlanOperator) -> f64 {
    op.subtree_cost + op.children.iter().map(sum_costs).sum::<f64>()
}

fn normalize_costs(op: &mut PlanOperator, total_cost: f64) {
    op.estimated_cost_pct = if total_cost > 0.0 {
        (op.subtree_cost / total_cost) * 100.0
    } else {
        0.0
    };
    for ch in &mut op.children {
        normalize_costs(ch, total_cost);
    }
}

pub fn parse_athena_plan_json(raw: &str) -> Option<PlanOperator> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    if end < start {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(&raw[start..=end]).ok()?;
    let map = val.as_object()?;

    // Pick fragment "0" if present, otherwise the lowest numeric fragment key
    let root_key = if map.contains_key("0") {
        "0".to_string()
    } else {
        map.keys()
            .min_by_key(|k| k.parse::<u64>().unwrap_or(u64::MAX))?
            .clone()
    };

    let root_val = map.get(&root_key)?;
    let mut visited = std::collections::HashSet::new();
    visited.insert(root_key);
    let mut tree = build_athena_node(root_val, map, &mut visited);

    let total_cost = sum_costs(&tree);
    normalize_costs(&mut tree, total_cost);
    Some(tree)
}

fn post_athena_rpc(
    client: &AthenaClient,
    target: &str,
    body: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let host = format!("athena.{}.amazonaws.com", client.config.region);
    let url = format!("https://{}/", host);
    let content_type = "application/x-amz-json-1.1";
    let payload = serde_json::to_vec(body)
        .map_err(|e| format!("Failed serializing Athena RPC body: {}", e))?;

    let signed = athena_odbc::sigv4::sign_request(
        &client.creds,
        "POST",
        &host,
        "/",
        "",
        &client.config.region,
        "athena",
        &[("content-type", content_type), ("x-amz-target", target)],
        &payload,
    );

    let mut req = client
        .http
        .post(&url)
        .header("host", &host)
        .header("content-type", content_type)
        .header("x-amz-target", target)
        .header("x-amz-date", &signed.amz_date)
        .header("x-amz-content-sha256", &signed.payload_hash)
        .header("authorization", &signed.authorization)
        .body(payload);
    if let Some(ref tok) = signed.session_token {
        req = req.header("x-amz-security-token", tok);
    }

    let resp = req
        .send()
        .map_err(|e| format!("Athena RPC {} failed: {}", target, e))?;
    let status = resp.status();
    let val: serde_json::Value = resp
        .json()
        .map_err(|e| format!("Invalid JSON from {} (HTTP {}): {}", target, status, e))?;
    if !status.is_success() {
        let msg = val
            .get("Message")
            .or_else(|| val.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("Athena API error");
        return Err(format!("Athena {} HTTP {}: {}", target, status.as_u16(), msg));
    }
    Ok(val)
}

/// Live Activity Monitor for Amazon Athena (`ListQueryExecutions` + `BatchGetQueryExecution`).
pub fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let cfg = build_config(profile, None)?;
    let client = AthenaClient::connect(cfg)?;

    let mut list_body = serde_json::json!({ "MaxResults": 30 });
    if let Some(ref wg) = client.config.workgroup {
        if !wg.trim().is_empty() {
            list_body["WorkGroup"] = serde_json::json!(wg.trim());
        }
    }
    let list_val = post_athena_rpc(&client, "AmazonAthena.ListQueryExecutions", &list_body)?;
    let ids: Vec<String> = list_val
        .get("QueryExecutionIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let batch_val = post_athena_rpc(
        &client,
        "AmazonAthena.BatchGetQueryExecution",
        &serde_json::json!({ "QueryExecutionIds": ids }),
    )?;

    let mut items = Vec::new();
    if let Some(arr) = batch_val.get("QueryExecutions").and_then(|v| v.as_array()) {
        for qe in arr {
            let qid = qe.get("QueryExecutionId").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let state = qe.pointer("/Status/State").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let wg = qe.get("WorkGroup").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let db = qe
                .pointer("/QueryExecutionContext/Database")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let stmt_type = qe.get("StatementType").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let scanned = qe
                .pointer("/Statistics/DataScannedInBytes")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let engine_ms = qe
                .pointer("/Statistics/EngineExecutionTimeInMillis")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let total_ms = qe
                .pointer("/Statistics/TotalExecutionTimeInMillis")
                .and_then(|v| v.as_i64())
                .unwrap_or(engine_ms);
            let sql = qe.get("Query").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let scanned_label = if scanned > 0 {
                format!("{:.2} MB scanned", scanned as f64 / (1024.0 * 1024.0))
            } else {
                "0 MB scanned".to_string()
            };
            items.push(ActiveSessionItem {
                session_id: qid,
                status: state,
                login_name: wg,
                database_name: db,
                command: stmt_type,
                wait_type: scanned_label,
                blocking_session_id: String::new(),
                cpu_ms: engine_ms,
                elapsed_ms: total_ms,
                sql_text: sql,
            });
        }
    }
    Ok(items)
}

/// Stop a running/queued Amazon Athena query execution (`StopQueryExecution`).
pub fn kill_session(profile: &ConnectionProfile, query_execution_id: &str) -> Result<String, String> {
    let qid = query_execution_id.trim();
    if qid.is_empty()
        || qid.len() > 128
        || !qid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("Invalid Athena QueryExecutionId.".into());
    }
    let cfg = build_config(profile, None)?;
    let client = AthenaClient::connect(cfg)?;
    client.stop_query_execution(qid)?;
    Ok(format!("Stopped Athena query {}", qid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lineage_reuses_glue_columns_for_the_entire_catalog() {
        let tables: Vec<_> = (0..231)
            .rev()
            .map(|i| GlueTableInfo {
                name: format!("Orders_{i:03}"),
                database: "Sales".into(),
                table_type: if i == 0 { "VIEW" } else { "TABLE" }.into(),
                description: String::new(),
                columns: vec![(format!("amount_{i}"), "decimal".into(), String::new())],
            })
            .collect();
        let mut cols = GlueColumns::new();
        let items = index_glue_tables(tables, Some(&mut cols));
        assert_eq!(cols.len(), 231);
        assert_eq!(items.first().unwrap().name, "Orders_001");
        assert_eq!(items.last().unwrap().kind, "VIEW");
        assert_eq!(cols["sales.orders_230"][0].name, "amount_230");
        assert_eq!(cols["sales.orders_000"][0].data_type, "decimal");
    }

    #[test]
    fn parses_multi_fragment_athena_explain_json() {
        let sample = r#"{
          "0": {
            "id": "6",
            "name": "Output",
            "descriptor": {},
            "estimates": [{"outputRowCount": 100.0, "cpuCost": 0.0, "memoryCost": 0.0, "networkCost": 0.0}],
            "children": [{
              "id": "10",
              "name": "Limit",
              "descriptor": {"count": "100"},
              "estimates": [{"outputRowCount": 100.0, "cpuCost": 250.0, "memoryCost": 0.0, "networkCost": 0.0}],
              "children": [{
                "id": "20",
                "name": "RemoteSource",
                "descriptor": {"sourceFragmentIds": "[1]"},
                "estimates": [],
                "children": []
              }]
            }]
          },
          "1": {
            "id": "0",
            "name": "TableScan",
            "descriptor": {"table": "awsdatacatalog:analytics_silver:orders_summary"},
            "estimates": [{"outputRowCount": "NaN", "cpuCost": 750.0, "memoryCost": 0.0, "networkCost": 0.0}],
            "children": []
          }
        }"#;

        let tree = parse_athena_plan_json(sample).expect("should parse");
        assert_eq!(tree.physical_op, "Output");
        assert_eq!(tree.children[0].logical_op, "Limit (100)");
        assert!((tree.children[0].estimated_cost_pct - 25.0).abs() < 0.01);
        let rs = &tree.children[0].children[0];
        assert_eq!(rs.physical_op, "RemoteSource");
        assert_eq!(rs.children.len(), 1);
        let scan = &rs.children[0];
        assert_eq!(scan.physical_op, "TableScan");
        assert_eq!(
            scan.object_name.as_deref(),
            Some("analytics_silver.orders_summary")
        );
        assert!((scan.estimated_cost_pct - 75.0).abs() < 0.01);
    }
}
