//! `streamline-dax` — Clean-room pure-Rust XMLA, DAX, VertiPaq Analyzer (.vpax),
//! Server Timings (FE / SE / DirectQuery / xmSQL / CALLBACKDATAID), Logical & Physical
//! Query Plans, Cold/Warm & Query-Group Benchmarking, Offline DAX Formatter, and Local
//! Power BI Desktop (`[MS-SSAS-T]` + `[MS-BINXML]`) engine for Streamline Studio.
//!
//! 100% MIT licensed. Zero `.NET`, zero `AdomdClient`, cross-platform macOS / Windows / Linux.

pub mod benchmark;
pub mod dmv;
pub mod formatter;
pub mod local_pbi;
pub mod models;
pub mod rest_fallback;
pub mod safety;
pub mod trace;
pub mod vertipaq;
pub mod xml_parse;
pub mod xmla_http;

use crate::models::{
    BenchmarkConfig, BenchmarkReport, DaxQueryResponse, DaxTarget, LocalPbiInstance, ModelSchema,
    QueryGroupBenchmarkReport, QueryGroupItem, SemanticModelInfo, VertiPaqOptions, VertiPaqReport,
};
use std::path::Path;
use std::time::Instant;

/// High-level unified facade over XMLA-over-HTTPS, Power BI REST `executeQueries` fallback,
/// and Local Power BI Desktop TCP (`msmdsrv.exe`).
pub struct DaxEngine;

impl DaxEngine {
    /// Discover Semantic Models in a Power BI / Fabric workspace (with Dataset GUIDs and
    /// duplicate display-name detection).
    pub async fn list_models(
        token: &str,
        workspace_or_endpoint: &str,
    ) -> Result<Vec<SemanticModelInfo>, String> {
        let ws = rest_fallback::resolve_workspace(token, workspace_or_endpoint).await?;
        rest_fallback::list_semantic_models(token, &ws.id, &ws.name).await
    }

    /// Discover running local Power BI Desktop instances (`msmdsrv.exe` on Windows).
    pub fn discover_local_desktop() -> Vec<LocalPbiInstance> {
        local_pbi::discover_local_pbi_instances()
    }

    /// Execute a DAX query or `$SYSTEM.*` DMV against any `DaxTarget`, with optional
    /// Server Timings and Logical/Physical Query Plan capture, and optional automatic
    /// Power BI Pro REST fallback when XMLA is disabled on the workspace.
    pub async fn execute_query(
        target: &DaxTarget,
        token: Option<&str>,
        dax: &str,
        max_rows: usize,
        capture_timings: bool,
        capture_plan: bool,
        allow_write: bool,
    ) -> Result<DaxQueryResponse, String> {
        if !allow_write {
            safety::validate_read_only_dax(dax)?;
        }

        match target {
            DaxTarget::LocalPbiDesktop { port, database, .. } => {
                let started = Instant::now();
                let mut client = local_pbi::LocalPbiTcpClient::connect(*port, database).await?;
                if client.catalog.is_empty() {
                    if let Ok(cats) = client.list_catalogs().await {
                        if let Some(first) = cats.into_iter().next() {
                            client.catalog = first;
                        }
                    }
                }
                let sets = client.execute_statement(dax, max_rows).await?;
                Ok(DaxQueryResponse {
                    result_sets: sets,
                    transport: "local_tcp_binxml".to_string(),
                    execution_ms: started.elapsed().as_millis() as u64,
                    warnings: vec![],
                    server_timings: None,
                    query_plan: None,
                })
            }
            DaxTarget::PowerBiRest {
                workspace_id,
                dataset_id,
                ..
            } => {
                let tok = token.ok_or_else(|| "Bearer token required for Power BI REST.".to_string())?;
                rest_fallback::execute_dax_rest(tok, workspace_id, dataset_id, dax, max_rows).await
            }
            DaxTarget::AzureAs { server, database } => {
                let tok = token.ok_or_else(|| "Bearer token required for Azure Analysis Services.".to_string())?;
                let started = Instant::now();
                let mut client = xmla_http::XmlaHttpClient::connect(server, database, tok).await?;
                let (sets, timings, plan, warnings) =
                    trace::execute_with_trace(&mut client, dax, max_rows, capture_timings, capture_plan)
                        .await?;
                client.end_session().await;
                Ok(DaxQueryResponse {
                    result_sets: sets,
                    transport: "xmla_https".to_string(),
                    execution_ms: started.elapsed().as_millis() as u64,
                    warnings,
                    server_timings: timings,
                    query_plan: plan,
                })
            }
            DaxTarget::PowerBiXmla {
                endpoint,
                workspace_id,
                model,
                dataset_id,
            } => {
                let tok = token.ok_or_else(|| "Bearer token required for Power BI / Fabric XMLA.".to_string())?;
                let started = Instant::now();

                // Resolve duplicate-name protection when dataset_id or workspace is provided
                let (resolved_ws_id, resolved_model_name, resolved_ds_id) =
                    resolve_pbi_ids(tok, endpoint, workspace_id.as_deref(), model, dataset_id.as_deref()).await;

                let catalog = resolved_model_name.as_deref().unwrap_or(model);
                match xmla_http::XmlaHttpClient::connect(endpoint, catalog, tok).await {
                    Ok(mut client) => {
                        match trace::execute_with_trace(
                            &mut client,
                            dax,
                            max_rows,
                            capture_timings,
                            capture_plan,
                        )
                        .await
                        {
                            Ok((sets, timings, plan, warnings)) => {
                                client.end_session().await;
                                Ok(DaxQueryResponse {
                                    result_sets: sets,
                                    transport: "xmla_https".to_string(),
                                    execution_ms: started.elapsed().as_millis() as u64,
                                    warnings,
                                    server_timings: timings,
                                    query_plan: plan,
                                })
                            }
                            Err(xmla_err) => {
                                client.end_session().await;
                                // Auto-fallback to Power BI REST executeQueries for Pro workspaces (EVALUATE only)
                                if is_xmla_unavailable_error(&xmla_err)
                                    && !dax.to_ascii_uppercase().contains("$SYSTEM.")
                                {
                                    if let (Some(ws_id), Some(ds_id)) = (resolved_ws_id, resolved_ds_id) {
                                        let mut resp = rest_fallback::execute_dax_rest(
                                            tok, &ws_id, &ds_id, dax, max_rows,
                                        )
                                        .await?;
                                        resp.warnings.push(format!(
                                            "XMLA endpoint unavailable ({}); automatically used Power BI REST executeQueries fallback.",
                                            xmla_err
                                        ));
                                        return Ok(resp);
                                    }
                                }
                                Err(xmla_err)
                            }
                        }
                    }
                    Err(conn_err) => {
                        if !dax.to_ascii_uppercase().contains("$SYSTEM.") {
                            if let (Some(ws_id), Some(ds_id)) = (resolved_ws_id, resolved_ds_id) {
                                let mut resp = rest_fallback::execute_dax_rest(
                                    tok, &ws_id, &ds_id, dax, max_rows,
                                )
                                .await?;
                                resp.warnings.push(format!(
                                    "XMLA endpoint unavailable ({}); automatically used Power BI REST executeQueries fallback.",
                                    conn_err
                                ));
                                return Ok(resp);
                            }
                        }
                        Err(conn_err)
                    }
                }
            }
        }
    }

    /// Load full Semantic Model schema via XMLA DMVs, automatically falling back to
    /// Power BI REST `INFO.VIEW.*()` DAX functions (works on Pro/PPU/Fabric workspaces!).
    pub async fn load_schema(
        endpoint: &str,
        model: &str,
        token: &str,
    ) -> Result<ModelSchema, String> {
        if let Ok(mut client) = xmla_http::XmlaHttpClient::connect(endpoint, model, token).await {
            let schema = dmv::load_model_schema(&mut client).await;
            client.end_session().await;
            if schema.is_ok() {
                return schema;
            }
        }
        let (ws_id, resolved_name, ds_id) =
            resolve_pbi_ids(token, endpoint, None, model, None).await;
        if let (Some(wid), Some(did)) = (ws_id, ds_id) {
            return dmv::load_model_schema_rest(
                token,
                &wid,
                &did,
                resolved_name.as_deref().unwrap_or(model),
            )
            .await;
        }
        Err(format!(
            "Could not load schema for '{}' via XMLA or Power BI REST INFO.VIEW.*().",
            model
        ))
    }

    /// Collect VertiPaq Analyzer metrics (XMLA storage DMVs with automatic Power BI REST
    /// `INFO.VIEW.*()` + table rowcount fallback for Pro/non-XMLA workspaces) and optionally write `.vpax`.
    pub async fn analyze_vertipaq(
        endpoint: &str,
        model: &str,
        token: &str,
        options: &VertiPaqOptions,
        export_vpax_path: Option<&Path>,
    ) -> Result<VertiPaqReport, String> {
        let report = match xmla_http::XmlaHttpClient::connect(endpoint, model, token).await {
            Ok(mut client) => {
                let res = vertipaq::collect_vertipaq_report(&mut client, options).await;
                client.end_session().await;
                match res {
                    Ok(r) => r,
                    Err(xmla_err) => {
                        collect_vertipaq_rest_fallback(endpoint, model, token, &xmla_err).await?
                    }
                }
            }
            Err(conn_err) => {
                collect_vertipaq_rest_fallback(endpoint, model, token, &conn_err).await?
            }
        };
        if let Some(path) = export_vpax_path {
            vertipaq::export_vpax(&report, path)?;
        }
        Ok(report)
    }

    /// Run a Cold/Warm benchmark for a single DAX query (XMLA + Trace + ClearCache,
    /// with automatic Power BI REST latency benchmark fallback when XMLA is unavailable).
    pub async fn benchmark_query(
        endpoint: &str,
        model: &str,
        token: &str,
        query_name: &str,
        dax: &str,
        cfg: &BenchmarkConfig,
    ) -> Result<BenchmarkReport, String> {
        safety::validate_read_only_dax(dax)?;
        if let Ok(mut client) = xmla_http::XmlaHttpClient::connect(endpoint, model, token).await {
            let res = benchmark::run_benchmark(&mut client, query_name, dax, cfg).await;
            client.end_session().await;
            if res.is_ok() {
                return res;
            }
        }
        // Fallback: REST latency benchmark (warm runs only — ClearCache requires XMLA)
        let (ws_id, resolved_name, ds_id) =
            resolve_pbi_ids(token, endpoint, None, model, None).await;
        if let (Some(wid), Some(did)) = (ws_id, ds_id) {
            let runs = cfg.warm_runs.clamp(1, 20);
            let mut samples = Vec::with_capacity(runs);
            for i in 0..runs {
                let resp = rest_fallback::execute_dax_rest(token, &wid, &did, dax, cfg.max_rows).await?;
                let rows = resp.result_sets.first().map(|r| r.total_rows_read).unwrap_or(0);
                samples.push(crate::models::BenchmarkRunSample {
                    iteration: i + 1,
                    cache_state: "warm".to_string(),
                    total_ms: resp.execution_ms,
                    fe_ms: None,
                    se_ms: None,
                    se_cpu_ms: None,
                    se_queries: None,
                    se_cache_hits: None,
                    dq_ms: None,
                    callback_data_id_count: None,
                    rows_returned: rows,
                });
            }
            let refs: Vec<&crate::models::BenchmarkRunSample> = samples.iter().collect();
            return Ok(BenchmarkReport {
                query_name: query_name.to_string(),
                model: resolved_name.unwrap_or_else(|| model.to_string()),
                cache_cleared: false,
                cold_stats: None,
                warm_stats: benchmark::compute_stats(&refs),
                samples,
                warnings: vec![
                    "Used Power BI REST executeQueries fallback (ClearCache and FE/SE XMLA trace require an active XMLA endpoint)."
                        .to_string(),
                ],
            });
        }
        Err(format!("Benchmark failed: could not connect to '{}' via XMLA or Power BI REST.", model))
    }

    /// Run a multi-query Query-Group benchmark suite.
    pub async fn benchmark_group(
        endpoint: &str,
        model: &str,
        token: &str,
        queries: &[QueryGroupItem],
        cfg: &BenchmarkConfig,
    ) -> Result<QueryGroupBenchmarkReport, String> {
        for q in queries {
            safety::validate_read_only_dax(&q.query)?;
        }
        let mut client = xmla_http::XmlaHttpClient::connect(endpoint, model, token).await?;
        let res = benchmark::run_query_group_benchmark(&mut client, queries, cfg).await;
        client.end_session().await;
        res
    }

    /// Offline pure-Rust DAX formatter (zero external network calls).
    pub fn format_dax(input: &str) -> String {
        formatter::format_dax(input)
    }

    /// Write-gated Semantic Model or table refresh (TMSL over XMLA, with Power BI REST fallback).
    pub async fn refresh_model(
        endpoint: &str,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        refresh_type: &str,
        tables: &[String],
    ) -> Result<String, String> {
        if let Ok(mut client) = xmla_http::XmlaHttpClient::connect(endpoint, model, token).await {
            let res = client.refresh_tmsl(model, refresh_type, tables).await;
            client.end_session().await;
            if res.is_ok() {
                return res;
            }
        }
        let ws = rest_fallback::resolve_workspace(token, endpoint).await?;
        let models = rest_fallback::list_semantic_models(token, &ws.id, &ws.name).await?;
        let target_key = dataset_id.unwrap_or(model);
        let ds = rest_fallback::resolve_model_from_list(&models, target_key)?;
        rest_fallback::refresh_dataset_rest(token, &ws.id, &ds.id, refresh_type, tables).await
    }
}

async fn collect_vertipaq_rest_fallback(
    endpoint: &str,
    model: &str,
    token: &str,
    xmla_err: &str,
) -> Result<VertiPaqReport, String> {
    let started = Instant::now();
    let (ws_id, resolved_name, ds_id) = resolve_pbi_ids(token, endpoint, None, model, None).await;
    let (Some(wid), Some(did)) = (ws_id, ds_id) else {
        return Err(format!(
            "VertiPaq Analyzer failed (XMLA: {}) and could not resolve workspace/dataset for REST fallback.",
            xmla_err
        ));
    };
    let schema = dmv::load_model_schema_rest(
        token,
        &wid,
        &did,
        resolved_name.as_deref().unwrap_or(model),
    )
    .await?;

    // Collect real table row counts via a single batched DAX ROW() query on visible user tables
    let mut storage_tables = Vec::new();
    let user_tables: Vec<&crate::models::ModelTable> = schema
        .tables
        .iter()
        .filter(|t| !t.is_private)
        .take(40)
        .collect();
    if !user_tables.is_empty() {
        let row_pairs: Vec<String> = user_tables
            .iter()
            .enumerate()
            .map(|(i, t)| {
                format!(
                    "\"t{}\", COUNTROWS('{}')",
                    i,
                    t.name.replace('\'', "''")
                )
            })
            .collect();
        let count_dax = format!("EVALUATE ROW({})", row_pairs.join(", "));
        if let Ok(resp) = rest_fallback::execute_dax_rest(token, &wid, &did, &count_dax, 1).await {
            if let Some(rs) = resp.result_sets.first() {
                if let Some(first_row) = rs.rows.first() {
                    for (col_idx, col) in rs.columns.iter().enumerate() {
                        let key_idx = col
                            .name
                            .trim_matches(|c| c == '[' || c == ']')
                            .strip_prefix('t')
                            .and_then(|s| s.parse::<usize>().ok());
                        if let (Some(ti), Some(Some(cnt_str))) =
                            (key_idx, first_row.get(col_idx))
                        {
                            if let Some(t) = user_tables.get(ti) {
                                let mut map = std::collections::HashMap::new();
                                map.insert("DIMENSION_NAME".to_string(), t.name.clone());
                                map.insert("TABLE_ID".to_string(), t.name.clone());
                                map.insert("ROWS_COUNT".to_string(), cnt_str.clone());
                                storage_tables.push(map);
                            }
                        }
                    }
                }
            }
        }
    }

    let mut report = vertipaq::build_vertipaq_report(
        &schema,
        &storage_tables,
        &[],
        &[],
        false,
        started.elapsed().as_millis() as u64,
    );
    report.diagnostics.push(crate::models::VertiPaqDiagnostic {
        severity: "info".to_string(),
        category: "Transport".to_string(),
        object: report.summary.model_name.clone(),
        message: "Collected via Power BI REST INFO.VIEW.*() + COUNTROWS (memory byte sizes require direct XMLA storage DMVs).".to_string(),
        recommendation: "Connect to a Premium/Fabric XMLA endpoint or local Power BI Desktop for full VertiPaq dictionary/segment byte breakdown.".to_string(),
    });
    Ok(report)
}

async fn resolve_pbi_ids(
    token: &str,
    endpoint: &str,
    workspace_id: Option<&str>,
    model: &str,
    dataset_id: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let ws_id = match workspace_id {
        Some(id) if !id.trim().is_empty() => Some(id.trim().to_string()),
        _ => rest_fallback::resolve_workspace(token, endpoint)
            .await
            .ok()
            .map(|w| w.id),
    };
    let Some(ref wid) = ws_id else {
        return (None, None, dataset_id.map(String::from));
    };

    if let Ok(models) = rest_fallback::list_semantic_models(token, wid, "").await {
        let lookup = dataset_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(model);
        if let Ok(m) = rest_fallback::resolve_model_from_list(&models, lookup) {
            return (ws_id, Some(m.name), Some(m.id));
        }
    }

    let valid_ds_id = dataset_id
        .and_then(|s| safety::validate_guid(s, "Dataset").ok());

    (ws_id, None, valid_ds_id)
}

fn is_xmla_unavailable_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("xmla")
        || lower.contains("403")
        || lower.contains("404")
        || lower.contains("premium")
        || lower.contains("capacity")
        || lower.contains("not enabled")
}
