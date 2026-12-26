//! `streamline-dax` — Clean-room pure-Rust XMLA, DAX, VertiPaq Analyzer (.vpax),
//! Server Timings (FE / SE / DirectQuery / xmSQL / CALLBACKDATAID), Logical & Physical
//! Query Plans, Cold/Warm & Query-Group Benchmarking, Offline DAX Formatter, and Local
//! Power BI Desktop (`[MS-SSAS-T]` + `[MS-BINXML]`) engine for Streamline Studio.
//!
//! Licensed under the Microsoft Public License (MS-PL). Zero `.NET`, zero `AdomdClient`, cross-platform macOS / Windows / Linux.
//! Automatically detects Power BI Pro (`isOnDedicatedCapacity == false`) vs Fabric / Premium
//! workspaces so Pro workspaces go straight to REST `executeQueries` + `INFO.VIEW.*()` cleanly!

pub mod authoring;
pub mod benchmark;
pub mod bpa;
pub mod ci_gate;
pub mod dmv;
pub mod e2e_lineage;
pub mod formatter;
pub mod html_report;
pub mod load_test;
pub mod local_pbi;
pub mod models;
pub mod params;
mod refresh_error;
pub mod rest_fallback;
pub mod safety;
pub mod tmdl;
pub mod trace;
pub mod upstream_parser;
pub mod vertipaq;
pub mod vpax_diff;
pub mod xml_parse;
pub mod xmla_http;

use crate::models::{
    BenchmarkConfig, BenchmarkReport, DaxQueryResponse, DaxTarget, LocalPbiInstance, ModelSchema,
    QueryGroupBenchmarkReport, QueryGroupItem, SemanticModelInfo, VertiPaqOptions, VertiPaqReport,
};
use std::path::Path;
use std::time::Instant;

/// Resolved Power BI workspace & dataset metadata (including Pro vs Fabric/Premium XMLA capability).
#[derive(Debug, Clone)]
pub struct ResolvedPbiContext {
    pub workspace_id: String,
    pub workspace_name: String,
    pub is_on_dedicated_capacity: bool,
    pub dataset_id: Option<String>,
    pub model_name: Option<String>,
}

/// High-level unified facade over XMLA-over-HTTPS, Power BI REST `executeQueries` + `INFO.VIEW.*()`,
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
    /// Server Timings and Logical/Physical Query Plan capture.
    ///
    /// Automatically detects Power BI Pro workspaces (`isOnDedicatedCapacity == false`) and
    /// routes directly to Power BI REST `executeQueries` without wasting time probing XMLA!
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
                let res = client.execute_statement(dax, max_rows).await;
                client.end_session().await;
                let sets = res?;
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
                let tok = token
                    .ok_or_else(|| "Bearer token required for Azure Analysis Services.".to_string())?;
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
                let tok = token
                    .ok_or_else(|| "Bearer token required for Power BI / Fabric XMLA.".to_string())?;
                let started = Instant::now();
                let is_dmv = is_dmv_statement(dax);

                let ctx = resolve_pbi_context(
                    tok,
                    endpoint,
                    workspace_id.as_deref(),
                    model,
                    dataset_id.as_deref(),
                )
                .await;
                let rest_ids = rest_model_ids(
                    ctx.as_ref(), endpoint, workspace_id.as_deref(), dataset_id.as_deref(),
                );

                // Power BI Pro workspaces do NOT have XMLA endpoints — route straight to REST cleanly!
                if let Some(ref c) = ctx {
                    if !c.is_on_dedicated_capacity {
                        if is_dmv {
                            return Err(format!(
                                "Workspace '{}' is a Power BI Pro workspace (no XMLA endpoint). `$SYSTEM.*` DMVs require Fabric / Premium / PPU capacity — use `EVALUATE INFO.VIEW.TABLES()` / `INFO.VIEW.COLUMNS()` / `INFO.VIEW.MEASURES()` instead.",
                                c.workspace_name
                            ));
                        }
                        if let Some(ref did) = c.dataset_id {
                            let mut resp = rest_fallback::execute_dax_rest(
                                tok,
                                &c.workspace_id,
                                did,
                                dax,
                                max_rows,
                            )
                            .await?;
                            if capture_timings || capture_plan {
                                resp.warnings.push(format!(
                                    "Workspace '{}' is Power BI Pro (REST mode) — XMLA Server Timings & Query Plans require Fabric / Premium capacity.",
                                    c.workspace_name
                                ));
                            }
                            return Ok(resp);
                        }
                    }
                }

                // Fabric / Premium / PPU or direct XMLA URL: try XMLA first, fallback cleanly to REST
                let catalog = ctx
                    .as_ref()
                    .and_then(|c| c.model_name.as_deref())
                    .unwrap_or(model);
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
                                if is_xmla_transport_error(&xmla_err) && !is_dmv {
                                    if let Some((wid, did)) = rest_ids {
                                        let mut resp = rest_fallback::execute_dax_rest(
                                            tok, &wid, &did, dax, max_rows,
                                        ).await?;
                                        resp.warnings.push(format!(
                                            "Executed via Power BI REST executeQueries (XMLA fallback: {}).",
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
                        if !is_dmv {
                            if let Some((wid, did)) = rest_ids {
                                let mut resp = rest_fallback::execute_dax_rest(
                                    tok, &wid, &did, dax, max_rows,
                                ).await?;
                                resp.warnings.push(format!(
                                    "Executed via Power BI REST executeQueries (XMLA unavailable: {}).",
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

    /// Load full Semantic Model schema via XMLA DMVs (Fabric/Premium) or `INFO.VIEW.*()` over
    /// Power BI REST (Pro/PPU/Fabric). Respects optional `workspace_id` & `dataset_id` GUIDs.
    pub async fn load_schema(
        endpoint: &str,
        model: &str,
        token: &str,
    ) -> Result<ModelSchema, String> {
        Self::load_schema_with_ids(endpoint, None, model, None, token).await
    }

    pub async fn load_schema_with_ids(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
    ) -> Result<ModelSchema, String> {
        let is_aas = endpoint.trim().to_ascii_lowercase().starts_with("asazure://");
        let ctx = if is_aas {
            None
        } else {
            resolve_pbi_context(token, endpoint, workspace_id, model, dataset_id).await
        };

        // Pro workspaces skip XMLA immediately and go straight to fast INFO.VIEW.*()
        let try_xmla = is_aas
            || ctx
                .as_ref()
                .map(|c| c.is_on_dedicated_capacity)
                .unwrap_or(true);

        let mut xmla_err = String::new();
        if try_xmla {
            let catalog = ctx
                .as_ref()
                .and_then(|c| c.model_name.as_deref())
                .unwrap_or(model);
            match xmla_http::XmlaHttpClient::connect(endpoint, catalog, token).await {
                Ok(mut client) => {
                    let schema = dmv::load_model_schema(&mut client).await;
                    client.end_session().await;
                    match schema {
                        Ok(s) => return Ok(s),
                        Err(e) => xmla_err = e,
                    }
                }
                Err(e) => xmla_err = e,
            }
        }

        if !is_aas {
            if let Some((wid, did)) = rest_model_ids(ctx.as_ref(), endpoint, workspace_id, dataset_id) {
                return dmv::load_model_schema_rest(
                    token,
                    &wid,
                    &did,
                    ctx.as_ref().and_then(|c| c.model_name.as_deref()).unwrap_or(model),
                )
                .await;
            }
        }

        Err(if xmla_err.is_empty() {
            format!(
                "Could not load schema for '{}' (workspace/dataset not resolved).",
                model
            )
        } else {
            xmla_err
        })
    }

    /// Collect VertiPaq Analyzer metrics (XMLA storage DMVs on Fabric/Premium, or automatic
    /// Power BI REST `INFO.VIEW.*()` + `COUNTROWS` on Pro workspaces) and optionally export `.vpax`.
    pub async fn analyze_vertipaq(
        endpoint: &str,
        model: &str,
        token: &str,
        options: &VertiPaqOptions,
        export_vpax_path: Option<&Path>,
    ) -> Result<VertiPaqReport, String> {
        Self::analyze_vertipaq_with_ids(endpoint, None, model, None, token, options, export_vpax_path)
            .await
    }

    pub async fn analyze_vertipaq_with_ids(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        options: &VertiPaqOptions,
        export_vpax_path: Option<&Path>,
    ) -> Result<VertiPaqReport, String> {
        if let Some(path) = export_vpax_path {
            safety::validate_vpax_output_path(path)?;
        }

        let is_aas = endpoint.trim().to_ascii_lowercase().starts_with("asazure://");
        let ctx = if is_aas {
            None
        } else {
            resolve_pbi_context(token, endpoint, workspace_id, model, dataset_id).await
        };

        let try_xmla = is_aas
            || ctx
                .as_ref()
                .map(|c| c.is_on_dedicated_capacity)
                .unwrap_or(true);

        let report = if try_xmla {
            let catalog = ctx
                .as_ref()
                .and_then(|c| c.model_name.as_deref())
                .unwrap_or(model);
            match xmla_http::XmlaHttpClient::connect(endpoint, catalog, token).await {
                Ok(mut client) => {
                    let res = vertipaq::collect_vertipaq_report(&mut client, options).await;
                    client.end_session().await;
                    match res {
                        Ok(r) => r,
                        Err(e) if !is_aas => {
                            collect_vertipaq_rest_fallback(ctx.as_ref(), model, token, &e).await?
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(e) if !is_aas => {
                    collect_vertipaq_rest_fallback(ctx.as_ref(), model, token, &e).await?
                }
                Err(e) => return Err(e),
            }
        } else {
            collect_vertipaq_rest_fallback(
                ctx.as_ref(),
                model,
                token,
                "Power BI Pro workspace (no XMLA endpoint)",
            )
            .await?
        };

        if let Some(path) = export_vpax_path {
            vertipaq::export_vpax(&report, path)?;
        }
        Ok(report)
    }

    /// Run a Cold/Warm benchmark for a single DAX query (XMLA + Trace + ClearCache on Fabric/Premium,
    /// or clean REST warm-run latency benchmark on Power BI Pro).
    pub async fn benchmark_query(
        endpoint: &str,
        model: &str,
        token: &str,
        query_name: &str,
        dax: &str,
        cfg: &BenchmarkConfig,
    ) -> Result<BenchmarkReport, String> {
        Self::benchmark_query_with_ids(endpoint, None, model, None, token, query_name, dax, cfg)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn benchmark_query_with_ids(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        query_name: &str,
        dax: &str,
        cfg: &BenchmarkConfig,
    ) -> Result<BenchmarkReport, String> {
        safety::validate_read_only_dax(dax)?;
        let is_aas = endpoint.trim().to_ascii_lowercase().starts_with("asazure://");
        let ctx = if is_aas {
            None
        } else {
            resolve_pbi_context(token, endpoint, workspace_id, model, dataset_id).await
        };

        let try_xmla = is_aas
            || ctx
                .as_ref()
                .map(|c| c.is_on_dedicated_capacity)
                .unwrap_or(true);

        if try_xmla {
            let catalog = ctx
                .as_ref()
                .and_then(|c| c.model_name.as_deref())
                .unwrap_or(model);
            if let Ok(mut client) = xmla_http::XmlaHttpClient::connect(endpoint, catalog, token).await
            {
                let res = benchmark::run_benchmark(&mut client, query_name, dax, cfg).await;
                client.end_session().await;
                if res.is_ok() {
                    return res;
                }
            }
        }

        if let Some(c) = ctx {
            if let Some(did) = c.dataset_id {
                return run_rest_benchmark(
                    token,
                    &c.workspace_id,
                    &c.workspace_name,
                    c.is_on_dedicated_capacity,
                    &did,
                    c.model_name.as_deref().unwrap_or(model),
                    query_name,
                    dax,
                    cfg,
                )
                .await;
            }
        }

        Err(format!(
            "Benchmark failed: could not connect to '{}' via XMLA or Power BI REST.",
            model
        ))
    }

    /// Run a multi-query Query-Group benchmark suite (supports both Fabric/Premium XMLA and Power BI Pro REST).
    pub async fn benchmark_group(
        endpoint: &str,
        model: &str,
        token: &str,
        queries: &[QueryGroupItem],
        cfg: &BenchmarkConfig,
    ) -> Result<QueryGroupBenchmarkReport, String> {
        Self::benchmark_group_with_ids(endpoint, None, model, None, token, queries, cfg).await
    }

    pub async fn benchmark_group_with_ids(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        queries: &[QueryGroupItem],
        cfg: &BenchmarkConfig,
    ) -> Result<QueryGroupBenchmarkReport, String> {
        for q in queries {
            safety::validate_read_only_dax(&q.query)?;
        }
        let mut results = Vec::with_capacity(queries.len());
        for q in queries {
            let rep = Self::benchmark_query_with_ids(
                endpoint,
                workspace_id,
                model,
                dataset_id,
                token,
                &q.name,
                &q.query,
                cfg,
            )
            .await?;
            results.push(rep);
        }
        Ok(QueryGroupBenchmarkReport {
            model: model.to_string(),
            executed_at_utc: chrono::Utc::now().to_rfc3339(),
            total_queries: results.len(),
            results,
        })
    }

    /// Offline pure-Rust DAX formatter (zero external network calls).
    pub fn format_dax(input: &str) -> String {
        formatter::format_dax(input)
    }

    /// Backward-compatible text result for CLI and library callers.
    pub async fn refresh_model(
        endpoint: &str,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        refresh_type: &str,
        tables: &[String],
    ) -> Result<String, String> {
        Self::submit_refresh(endpoint, None, model, dataset_id, token, refresh_type, tables)
            .await
            .map(|receipt| receipt.message)
    }

    /// Submit one confirmed write. The ordinary Power BI action always uses
    /// the same workspace and dataset as history, independent of capacity.
    pub async fn submit_refresh(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        refresh_type: &str,
        tables: &[String],
    ) -> Result<models::RefreshReceipt, String> {
        let standard = refresh_type.trim().eq_ignore_ascii_case("standard");
        let aas = endpoint.trim().to_ascii_lowercase().starts_with("asazure://");
        if standard {
            if aas || !tables.is_empty() {
                return Err("Standard refresh requires a whole Power BI semantic model. Use a processing type for Azure Analysis Services or specific tables.".into());
            }
        } else {
            safety::normalize_refresh_type(refresh_type)?;
        }
        if aas {
            let mut client = xmla_http::XmlaHttpClient::connect(endpoint, model, token).await?;
            let result = client.refresh_tmsl(model, refresh_type, tables).await;
            client.end_session().await;
            return result.map(|message| models::RefreshReceipt { request_id: None, message });
        }

        let (wid, did) = refresh_target(token, endpoint, workspace_id, model, dataset_id).await?;
        if !standard {
            // Explicit TMSL processing retains XMLA support. Fall back to
            // REST only during discovery, never after attempting a write.
            if let Some(catalog) = xmla_refresh_catalog(token, &wid, &did).await {
                if let Ok(mut client) = xmla_http::XmlaHttpClient::connect(&wid, &catalog, token).await {
                    let result = client.refresh_tmsl(&catalog, refresh_type, tables).await;
                    client.end_session().await;
                    return result.map(|message| models::RefreshReceipt { request_id: None, message });
                }
            }
        }
        rest_fallback::submit_dataset_refresh(token, &wid, &did, refresh_type, tables).await
    }

    /// Import an existing `.vpax` ZIP archive (Streamline Studio, DAX Studio, or Bravo)
    /// into a `VertiPaqReport` for offline viewing.
    pub fn import_vpax(input_path: &Path) -> Result<VertiPaqReport, String> {
        vertipaq::import_vpax(input_path)
    }

    /// Compare two `.vpax` archives on disk (Before vs. After optimization diff).
    pub fn diff_vpax_files(
        before_path: &Path,
        after_path: &Path,
    ) -> Result<crate::models::VpaxDiffReport, String> {
        vpax_diff::diff_vpax_files(before_path, after_path)
    }

    /// Compare two in-memory `VertiPaqReport` snapshots.
    pub fn diff_vpax_reports(
        before: &VertiPaqReport,
        after: &VertiPaqReport,
    ) -> crate::models::VpaxDiffReport {
        vpax_diff::diff_vpax_reports(before, after)
    }

    /// Run Best Practice Analyzer (36 rules) against a schema and/or VertiPaq report.
    pub fn run_bpa(
        schema: Option<&ModelSchema>,
        vertipaq: Option<&VertiPaqReport>,
        source_kind: &str,
        min_severity: Option<&str>,
    ) -> crate::models::BpaReport {
        bpa::run_bpa(schema, vertipaq, source_kind, min_severity)
    }

    /// Load an offline PBIP / `.SemanticModel` / TMDL folder into `(ModelSchema, VertiPaqReport)`.
    pub fn load_tmdl_folder(path: &Path) -> Result<(ModelSchema, VertiPaqReport), String> {
        tmdl::load_tmdl_folder(path)
    }

    /// Extract unique `@ParamName` parameters from a DAX query (comment/string/bracket-aware).
    pub fn extract_dax_parameters(dax: &str) -> Vec<String> {
        params::extract_dax_parameters(dax)
    }

    /// Bind typed `@ParamName` values safely into a DAX query.
    pub fn bind_dax_parameters(
        dax: &str,
        values: &[crate::models::DaxParameterValue],
    ) -> Result<String, String> {
        params::bind_dax_parameters(dax, values)
    }

    /// Build interactive DAX Measure Dependency & Blast-Radius Graph (with Mermaid export).
    pub fn build_measure_lineage(
        schema: &ModelSchema,
        focus_measure: Option<&str>,
    ) -> crate::models::MeasureLineageGraph {
        dmv::build_measure_lineage(schema, focus_measure)
    }

    /// Run a bounded, cancellable concurrent load test against a Semantic Model.
    pub async fn run_load_test(
        target: &DaxTarget,
        token: Option<&str>,
        model_label: &str,
        cfg: &crate::models::LoadTestConfig,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<crate::models::LoadTestReport, String> {
        load_test::run_load_test(target, token, model_label, cfg, cancel).await
    }

    /// Fetch Power BI / Fabric Semantic Model refresh history (`GET /refreshes?$top=N`).
    pub async fn get_refresh_history(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        top: usize,
    ) -> Result<Vec<crate::models::RefreshHistoryEntry>, String> {
        let (wid, did) = refresh_target(token, endpoint, workspace_id, model, dataset_id).await?;
        rest_fallback::get_refresh_history(token, &wid, &did, top).await
    }

    /// Generate a self-contained, print-to-PDF HTML Semantic Model Health Report.
    pub fn generate_audit_html_report(input: &crate::models::AuditHtmlReportInput) -> String {
        html_report::generate_audit_html_report(input)
    }

    /// Write a self-contained HTML Semantic Model Health Report safely to disk.
    pub fn write_audit_html_report(
        input: &crate::models::AuditHtmlReportInput,
        path: &Path,
    ) -> Result<u64, String> {
        html_report::write_audit_html_report(input, path)
    }

    /// Generate a shareable 100% offline Interactive HTML Lineage & Audit Pack (v0.9.0).
    pub fn generate_e2e_lineage_html_pack(graph: &crate::models::E2eLineageGraph) -> String {
        html_report::generate_e2e_lineage_html_pack(graph)
    }

    /// Write a shareable 100% offline Interactive HTML Lineage & Audit Pack safely to disk (v0.9.0).
    pub fn write_e2e_lineage_html_pack(
        graph: &crate::models::E2eLineageGraph,
        path: &Path,
    ) -> Result<u64, String> {
        html_report::write_e2e_lineage_html_pack(graph, path)
    }

    /// Deploy a validated DAX measure edit via TMSL `createOrReplace` over XMLA-over-HTTPS (write-gated).
    pub async fn deploy_measure_xmla(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        spec: &crate::models::MeasureEditSpec,
    ) -> Result<crate::models::MeasureEditApplyResult, String> {
        let is_aas = endpoint.trim().to_ascii_lowercase().starts_with("asazure://");
        let ctx = if is_aas {
            None
        } else {
            resolve_pbi_context(token, endpoint, workspace_id, model, dataset_id).await
        };
        if let Some(ref c) = ctx {
            if !c.is_on_dedicated_capacity {
                return Err(format!(
                    "Workspace '{}' is Power BI Pro (no XMLA write endpoint). Live XMLA measure deployment requires a Fabric / Premium / PPU capacity with XMLA read-write enabled (use local PBIP/TMDL authoring for Pro workspaces).",
                    c.workspace_name
                ));
            }
        }
        let catalog = ctx
            .as_ref()
            .and_then(|c| c.model_name.as_deref())
            .unwrap_or(model);
        let schema = Self::load_schema_with_ids(endpoint, workspace_id, catalog, dataset_id, token)
            .await?;
        let preview = authoring::preview_xmla_measure_edit(&schema, spec)?;
        authoring::verify_expected_revision_required(
            spec.expected_revision.as_deref(),
            &preview.base_revision,
            &preview.target_location,
        )?;
        let expected_measure = authoring::compute_expected_measure(&schema, spec);
        let mut client = xmla_http::XmlaHttpClient::connect(endpoint, catalog, token).await?;
        let res = client.execute_tmsl_json(&preview.tmsl_payload).await;
        client.end_session().await;
        res?;
        let target_name = expected_measure.name.clone();
        // H03: Post-deploy verification confirming full deployed measure expression, description,
        // display folder, format string, and visibility match on the live XMLA model.
        let post_schema =
            Self::load_schema_with_ids(endpoint, workspace_id, catalog, dataset_id, token).await?;
        authoring::verify_xmla_post_deploy(&post_schema, &expected_measure, catalog)?;
        let new_errors = preview
            .bpa_new_findings
            .iter()
            .filter(|f| f.severity == "error")
            .count();
        Ok(crate::models::MeasureEditApplyResult {
            target_kind: "xmla".to_string(),
            target_location: preview.target_location,
            measure_name: target_name.clone(),
            table_name: spec.table_name.trim().to_string(),
            message: format!(
                "Deployed & verified measure '{}' to '{}' via TMSL createOrReplace (BPA health: {}/100; core properties updated — use TMDL for KPIs/custom annotations).",
                target_name, catalog, preview.bpa_after_score
            ),
            bpa_after_score: preview.bpa_after_score,
            bpa_new_errors: new_errors,
        })
    }

    /// Capture live multi-session queries (`All Queries` server trace) on a Fabric / Premium
    /// or Azure Analysis Services XMLA endpoint for up to `duration_secs` seconds.
    pub async fn capture_all_queries(
        endpoint: &str,
        workspace_id: Option<&str>,
        model: &str,
        dataset_id: Option<&str>,
        token: &str,
        duration_secs: u64,
        max_events: usize,
        filter_to_model: bool,
        clear_cache_on_start: bool,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<crate::models::AllQueriesEvent>, String> {
        let is_aas = endpoint.trim().to_ascii_lowercase().starts_with("asazure://");
        let ctx = if is_aas {
            None
        } else {
            resolve_pbi_context(token, endpoint, workspace_id, model, dataset_id).await
        };
        if let Some(ref c) = ctx {
            if !c.is_on_dedicated_capacity {
                return Err(format!(
                    "Workspace '{}' is Power BI Pro (no XMLA endpoint). All Queries live tracing requires a Fabric / Premium / PPU capacity with XMLA enabled.",
                    c.workspace_name
                ));
            }
        }
        let catalog = ctx
            .as_ref()
            .and_then(|c| c.model_name.as_deref())
            .unwrap_or(model);
        let mut client = xmla_http::XmlaHttpClient::connect(endpoint, catalog, token).await?;
        let res = trace::capture_all_queries(
            &mut client,
            duration_secs,
            max_events,
            filter_to_model,
            clear_cache_on_start,
            cancel,
        )
        .await;
        client.end_session().await;
        res
    }

    /// Build a safe DAX `EVALUATE` query to export a full Semantic Model table or a subset
    /// of specific columns (DaxStudio#1345 parity), with optional row cap.
    pub fn build_export_table_dax(
        table: &str,
        columns: &[String],
        max_rows: Option<usize>,
    ) -> String {
        let clean_table = table
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>();
        let t_esc = clean_table.replace('\'', "''");
        let base_expr = if columns.is_empty() {
            format!("'{}'", t_esc)
        } else {
            let pairs: Vec<String> = columns
                .iter()
                .map(|c| c.trim().chars().filter(|ch| !ch.is_control()).collect::<String>())
                .filter(|c| !c.is_empty())
                .map(|c| {
                    let alias = c.replace('"', "\"\"");
                    let col_esc = c.replace(']', "]]");
                    format!("\"{}\", '{}'[{}]", alias, t_esc, col_esc)
                })
                .collect();
            if pairs.is_empty() {
                format!("'{}'", t_esc)
            } else {
                format!("SELECTCOLUMNS('{}', {})", t_esc, pairs.join(", "))
            }
        };
        match max_rows {
            Some(n) if n > 0 => format!("EVALUATE\nTOPN({}, {})", n, base_expr),
            _ => format!("EVALUATE\n{}", base_expr),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_rest_benchmark(
    token: &str,
    workspace_id: &str,
    workspace_name: &str,
    is_dedicated: bool,
    dataset_id: &str,
    model_name: &str,
    query_name: &str,
    dax: &str,
    cfg: &BenchmarkConfig,
) -> Result<BenchmarkReport, String> {
    let runs = cfg.warm_runs.clamp(1, 20);
    let mut samples = Vec::with_capacity(runs);
    for i in 0..runs {
        let resp =
            rest_fallback::execute_dax_rest(token, workspace_id, dataset_id, dax, cfg.max_rows)
                .await?;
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
    let note = if !is_dedicated {
        format!(
            "Workspace '{}' is Power BI Pro (REST mode) — ClearCache cold runs and XMLA FE/SE trace timings require Fabric / Premium capacity.",
            workspace_name
        )
    } else {
        "Executed via Power BI REST executeQueries fallback (ClearCache & XMLA FE/SE trace require direct XMLA endpoint)."
            .to_string()
    };
    Ok(BenchmarkReport {
        query_name: query_name.to_string(),
        model: model_name.to_string(),
        cache_cleared: false,
        cold_stats: None,
        warm_stats: benchmark::compute_stats(&refs),
        samples,
        warnings: vec![note],
    })
}

async fn collect_vertipaq_rest_fallback(
    ctx: Option<&ResolvedPbiContext>,
    model: &str,
    token: &str,
    reason: &str,
) -> Result<VertiPaqReport, String> {
    let started = Instant::now();
    let Some(c) = ctx else {
        return Err(format!("VertiPaq Analyzer failed: {}", reason));
    };
    let Some(ref did) = c.dataset_id else {
        return Err(format!(
            "VertiPaq Analyzer failed ({}) and semantic model '{}' was not found in workspace '{}'.",
            reason, model, c.workspace_name
        ));
    };

    let model_name = c.model_name.as_deref().unwrap_or(model);
    let schema = dmv::load_model_schema_rest(token, &c.workspace_id, did, model_name).await?;

    // Collect real table row counts via chunked DAX ROW() queries (5 tables per batch with
    // per-table fallback so one measure-only/error table never zeroes out the whole model!).
    let mut storage_tables = Vec::new();
    let tables_with_cols: std::collections::HashSet<String> = schema
        .columns
        .iter()
        .map(|c| c.table_name.to_ascii_lowercase())
        .collect();
    let user_tables: Vec<&crate::models::ModelTable> = schema
        .tables
        .iter()
        .filter(|t| !t.is_private && tables_with_cols.contains(&t.name.to_ascii_lowercase()))
        .collect();
    let total_user_tables = user_tables.len();
    let sampled_tables: Vec<&crate::models::ModelTable> =
        user_tables.into_iter().take(60).collect();

    for chunk in sampled_tables.chunks(5) {
        let row_pairs: Vec<String> = chunk
            .iter()
            .enumerate()
            .map(|(i, t)| format!("\"t{}\", COUNTROWS('{}')", i, t.name.replace('\'', "''")))
            .collect();
        let count_dax = format!("EVALUATE ROW({})", row_pairs.join(", "));
        if let Ok(resp) =
            rest_fallback::execute_dax_rest(token, &c.workspace_id, did, &count_dax, 1).await
        {
            if let Some(rs) = resp.result_sets.first() {
                if let Some(first_row) = rs.rows.first() {
                    for (col_idx, col) in rs.columns.iter().enumerate() {
                        let key_idx = col
                            .name
                            .trim_matches(|ch| ch == '[' || ch == ']')
                            .strip_prefix('t')
                            .and_then(|s| s.parse::<usize>().ok());
                        if let (Some(ti), Some(Some(cnt_str))) =
                            (key_idx, first_row.get(col_idx))
                        {
                            if let Some(t) = chunk.get(ti) {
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
        } else {
            // Batch failed (e.g. one calculated/restricted table) — query each table individually
            for t in chunk {
                let single_dax = format!(
                    "EVALUATE ROW(\"c\", COUNTROWS('{}'))",
                    t.name.replace('\'', "''")
                );
                if let Ok(resp) =
                    rest_fallback::execute_dax_rest(token, &c.workspace_id, did, &single_dax, 1)
                        .await
                {
                    if let Some(cnt_str) = resp
                        .result_sets
                        .first()
                        .and_then(|rs| rs.rows.first())
                        .and_then(|r| r.first())
                        .and_then(|v| v.as_ref())
                    {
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

    let mut report = vertipaq::build_vertipaq_report(
        &schema,
        &storage_tables,
        &[],
        &[],
        false,
        started.elapsed().as_millis() as u64,
    );

    let msg = if !c.is_on_dedicated_capacity {
        format!(
            "Workspace '{}' is Power BI Pro (no XMLA endpoint). Collected schema, relationships, diagnostics & table row counts via INFO.VIEW.*() + COUNTROWS.",
            c.workspace_name
        )
    } else {
        format!(
            "Collected schema, relationships, diagnostics & table row counts via Power BI REST INFO.VIEW.*() + COUNTROWS (XMLA fallback: {}).",
            reason
        )
    };
    report.diagnostics.push(crate::models::VertiPaqDiagnostic {
        severity: "info".to_string(),
        category: "Transport".to_string(),
        object: report.summary.model_name.clone(),
        message: msg,
        recommendation: "Sign in with Entra Browser SSO on a Fabric / Premium capacity with XMLA enabled (or Local Power BI Desktop) for full dictionary & segment byte breakdown."
            .to_string(),
    });
    if total_user_tables > 60 {
        report.diagnostics.push(crate::models::VertiPaqDiagnostic {
            severity: "info".to_string(),
            category: "RowCountSample".to_string(),
            object: report.summary.model_name.clone(),
            message: format!(
                "Row counts were queried for the first 60 of {} visible tables in REST mode.",
                total_user_tables
            ),
            recommendation: "Connect via XMLA or Local Power BI Desktop for instant all-table row counts via DISCOVER_STORAGE_TABLES."
                .to_string(),
        });
    }
    Ok(report)
}

/// A user can have access to a model even when workspace enumeration or
/// XMLA discovery is restricted. Only read operations can use this fallback.
fn rest_model_ids(
    ctx: Option<&ResolvedPbiContext>,
    endpoint: &str,
    workspace_id: Option<&str>,
    dataset_id: Option<&str>,
) -> Option<(String, String)> {
    if let Some(c) = ctx {
        return Some((c.workspace_id.clone(), c.dataset_id.clone()?));
    }
    let workspace = workspace_id.filter(|id| !id.trim().is_empty()).unwrap_or(endpoint);
    Some((
        safety::validate_guid(workspace, "Workspace").ok()?,
        safety::validate_guid(dataset_id?, "Dataset").ok()?,
    ))
}

/// The XMLA handshake takes a display name. Use the ID-addressed REST API
/// when a model cannot be identified unambiguously by that name.
async fn xmla_refresh_catalog(token: &str, wid: &str, did: &str) -> Option<String> {
    let ws = rest_fallback::resolve_workspace(token, wid).await.ok()?;
    if !ws.is_on_dedicated_capacity {
        return None;
    }
    rest_fallback::list_semantic_models(token, wid, &ws.name).await.ok()?
        .into_iter()
        .find(|m| m.id.eq_ignore_ascii_case(did) && !m.duplicate_name)
        .map(|m| m.name)
}

/// Use one target resolver for history and refresh submissions. A pinned
/// model never falls back to another model with the same display name.
async fn refresh_target(
    token: &str,
    endpoint: &str,
    workspace_id: Option<&str>,
    model: &str,
    dataset_id: Option<&str>,
) -> Result<(String, String), String> {
    let reference = workspace_id.filter(|s| !s.trim().is_empty()).unwrap_or(endpoint);
    let workspace = rest_fallback::extract_workspace_segment(reference);
    let (wid, name) = match safety::validate_guid(&workspace, "Workspace") {
        Ok(id) => (id, workspace),
        Err(_) => {
            let ws = rest_fallback::resolve_workspace(token, reference).await?;
            (ws.id, ws.name)
        }
    };
    let did = if let Some(id) = dataset_id.filter(|s| !s.trim().is_empty()) {
        safety::validate_guid(id, "Dataset")?
    } else {
        let models = rest_fallback::list_semantic_models(token, &wid, &name).await?;
        rest_fallback::resolve_model_from_list(&models, model)?.id
    };
    Ok((wid, did))
}

pub async fn resolve_pbi_context(
    token: &str,
    endpoint: &str,
    workspace_id: Option<&str>,
    model: &str,
    dataset_id: Option<&str>,
) -> Option<ResolvedPbiContext> {
    let ws = match workspace_id.filter(|s| !s.trim().is_empty()) {
        Some(wid) => rest_fallback::resolve_workspace(token, wid).await.ok(),
        None => rest_fallback::resolve_workspace(token, endpoint).await.ok(),
    }?;

    if let Ok(models) = rest_fallback::list_semantic_models(token, &ws.id, &ws.name).await {
        let lookup = dataset_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(model);
        if let Ok(m) = rest_fallback::resolve_model_from_list(&models, lookup) {
            return Some(ResolvedPbiContext {
                workspace_id: ws.id,
                workspace_name: ws.name,
                is_on_dedicated_capacity: ws.is_on_dedicated_capacity,
                dataset_id: Some(m.id),
                model_name: Some(m.name),
            });
        }
    }

    let valid_ds_id = dataset_id.and_then(|s| safety::validate_guid(s, "Dataset").ok());
    Some(ResolvedPbiContext {
        workspace_id: ws.id,
        workspace_name: ws.name,
        is_on_dedicated_capacity: ws.is_on_dedicated_capacity,
        dataset_id: valid_ds_id,
        model_name: None,
    })
}

fn is_dmv_statement(dax: &str) -> bool {
    safety::strip_dax_comments_and_literals(dax)
        .to_ascii_uppercase()
        .contains("$SYSTEM.")
}

fn is_xmla_transport_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("xmla http 403")
        || lower.contains("xmla http 404")
        || lower.contains("xmla http 400")
        || lower.contains("xmla http 401")
        || lower.contains("xmla http 500")
        || lower.contains("xmla https request failed")
        || lower.contains("could not resolve power bi xmla")
        || lower.contains("workspace discovery failed")
        || lower.contains("generateastoken failed")
        || lower.contains("clusterresolve failed")
        || lower.contains("not assigned to a fabric or power bi premium capacity")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn history_uses_the_fabric_targets_without_workspace_or_dataset_discovery() {
        let ws = uuid::Uuid::new_v4().to_string();
        let ds = uuid::Uuid::new_v4().to_string();
        for (endpoint, workspace) in [
            ("Unrelated name", Some(ws.as_str())),
            (ws.as_str(), None),
        ] {
            let ids = refresh_target("", endpoint, workspace, "Sales", Some(&ds)).await;
            assert_eq!(ids.unwrap(), (ws.clone(), ds.clone()));
        }
        let bad = refresh_target("", &ws, None, "Sales", Some("bad-id")).await;
        assert!(bad.unwrap_err().contains("Invalid Dataset GUID"));
    }

    #[test]
    fn rest_reads_require_both_ids_if_discovery_failed() {
        let ws = uuid::Uuid::new_v4().to_string();
        let ds = uuid::Uuid::new_v4().to_string();
        assert_eq!(
            rest_model_ids(None, "ignored", Some(&ws), Some(&ds)),
            Some((ws.clone(), ds.clone()))
        );
        assert!(rest_model_ids(None, "Workspace", None, Some(&ds)).is_none());
        assert!(rest_model_ids(None, &ws, None, None).is_none());
        assert!(rest_model_ids(None, &ws, Some("invalid"), Some(&ds)).is_none());
    }

    #[test]
    fn ignores_system_mentions_inside_dax_comments() {
        assert!(!is_dmv_statement(
            "-- Note: $SYSTEM.TMSCHEMA_MEASURES requires XMLA\nEVALUATE ROW(\"x\", 1)"
        ));
        assert!(is_dmv_statement("SELECT * FROM $SYSTEM.TMSCHEMA_MEASURES"));
    }
}
