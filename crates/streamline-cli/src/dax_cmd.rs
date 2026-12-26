//! `streamline dax` CLI subcommands, `dax_*` MCP tools, and VS Code/Cursor RPC methods.
//! Works both with saved Streamline Studio connections (`--conn`) AND ad-hoc (`--workspace` /
//! `--model` via Azure CLI / Bearer token) for Linux containers & CI/CD pipelines.

use clap::Subcommand;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use streamline_core::models::{AuthMode, ConnectionProfile, EngineKind};
use streamline_core::powerbi;
use streamline_dax::models::{
    AuditHtmlReportInput, BenchmarkConfig, DaxParameterValue, LoadTestConfig, QueryGroupItem,
    VertiPaqOptions,
};

static RPC_ALL_QUERIES_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static RPC_LOAD_TEST_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
static RPC_E2E_JOBS: std::sync::LazyLock<streamline_core::tab_jobs::TabJobs> =
    std::sync::LazyLock::new(Default::default);
static RPC_E2E_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Subcommand)]
pub enum DaxCommands {
    /// Discover Semantic Models in a Fabric / Power BI workspace (flags duplicate names & shows GUIDs)
    Models {
        /// Saved Streamline connection name/ID (optional if --workspace is provided)
        #[arg(long)]
        conn: Option<String>,
        /// Fabric / Power BI workspace name, GUID, or powerbi:// XMLA URI
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect Semantic Model schema (tables, columns, measures w/ DAX, relationships, calc groups)
    Schema {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Optional local PBIP / .SemanticModel / TMDL folder path (offline mode)
        #[arg(long)]
        tmdl: Option<PathBuf>,
        #[arg(long)]
        measures_only: bool,
        #[arg(long)]
        json: bool,
    },
    /// Execute a DAX query (with optional --timings, --plan, and --param Name[:type]=Value)
    Query {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Optional Dataset GUID (disambiguates duplicate model names)
        #[arg(long)]
        dataset_id: Option<String>,
        /// Local Power BI Desktop TCP port (overrides workspace/XMLA)
        #[arg(long)]
        local_port: Option<u16>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        /// Parameter bindings for @ParamName tokens (Name=Value or Name:type=Value)
        #[arg(long)]
        param: Vec<String>,
        #[arg(long, default_value_t = 1000)]
        max_rows: usize,
        /// Capture Server Timings (FE / SE / DirectQuery / xmSQL / CALLBACKDATAID)
        #[arg(long)]
        timings: bool,
        /// Capture Logical & Physical DAX Query Plans
        #[arg(long)]
        plan: bool,
        #[arg(long)]
        allow_write: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run VertiPaq Analyzer (fast DMV-only by default; optional --export-vpax & --html report)
    Vertipaq {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Opt-in batched DAX data stats (RI violation checks)
        #[arg(long)]
        with_data_stats: bool,
        #[arg(long, default_value_t = 25)]
        batch_size: usize,
        /// Export standard .vpax ZIP archive (compatible with DAX Studio / Bravo)
        #[arg(long)]
        export_vpax: Option<PathBuf>,
        /// Export self-contained print-to-PDF HTML Health Report
        #[arg(long)]
        html: Option<PathBuf>,
        #[arg(long, default_value_t = 20)]
        top: usize,
        #[arg(long)]
        json: bool,
    },
    /// Benchmark a DAX query (ClearCache + cold/warm runs + FE/SE/DQ/CALLBACKDATAID stats)
    Benchmark {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, default_value = "Query")]
        name: String,
        #[arg(long, default_value_t = 3)]
        cold: usize,
        #[arg(long, default_value_t = 5)]
        warm: usize,
        /// Disable Server Timings trace collection (wall-clock only)
        #[arg(long)]
        no_timings: bool,
        #[arg(long)]
        json: bool,
    },
    /// Benchmark a suite/folder of .dax files or a JSON query-group (DaxStudio#1510)
    BenchmarkGroup {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Directory of .dax files OR JSON file ([{ "name": "...", "query": "..." }])
        #[arg(long)]
        dir_or_json: PathBuf,
        #[arg(long, default_value_t = 2)]
        cold: usize,
        #[arg(long, default_value_t = 3)]
        warm: usize,
        #[arg(long)]
        no_timings: bool,
        #[arg(long)]
        json: bool,
    },
    /// Offline pure-Rust DAX formatter (zero external network calls)
    Format {
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        in_place: bool,
    },
    /// Trigger a TMSL / REST refresh of a Semantic Model or specific tables (write-gated)
    Refresh {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Use standard for a Power BI on-demand model refresh. Automatic processes non-ready partitions only.
        #[arg(long, default_value = "automatic")]
        refresh_type: String,
        /// Optional table name(s) to refresh instead of full model
        #[arg(long)]
        table: Vec<String>,
        /// Required explicit confirmation flag to perform refresh writes
        #[arg(long)]
        allow_write: bool,
    },
    /// Discover running local Power BI Desktop Analysis Services instances (Windows)
    LocalDesktop {
        #[arg(long)]
        json: bool,
    },
    /// Open and analyze an existing .vpax archive offline (Streamline Studio, DAX Studio, or Bravo)
    ImportVpax {
        /// Path to .vpax ZIP archive
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value_t = 20)]
        top: usize,
        #[arg(long)]
        json: bool,
    },
    /// Capture live queries across all sessions on a Power BI / Fabric Semantic Model (All Queries Trace)
    AllQueries {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Capture window in seconds (3..=90)
        #[arg(long, default_value_t = 20)]
        duration: u64,
        /// Maximum number of query events to capture
        #[arg(long, default_value_t = 100)]
        max_events: usize,
        /// Capture queries across all models on the server instead of filtering to --model
        #[arg(long)]
        all_models: bool,
        #[arg(long)]
        json: bool,
    },
    /// Compare two .vpax VertiPaq archives (Before vs. After optimization diff)
    DiffVpax {
        #[arg(long)]
        before: PathBuf,
        #[arg(long)]
        after: PathBuf,
        /// Optional self-contained HTML comparison report output path
        #[arg(long)]
        html: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Run Best Practice Analyzer (36 rules) on a live model, .vpax archive, or offline PBIP/TMDL folder
    Bpa {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Offline .vpax archive to analyze
        #[arg(long)]
        vpax: Option<PathBuf>,
        /// Offline PBIP / .SemanticModel / TMDL folder to analyze
        #[arg(long)]
        tmdl: Option<PathBuf>,
        /// Minimum severity to include: info | warning | error
        #[arg(long)]
        min_severity: Option<String>,
        /// Exit non-zero if any finding meets or exceeds this severity (error | warning | info)
        #[arg(long)]
        fail_on: Option<String>,
        /// Export self-contained HTML report
        #[arg(long)]
        html: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Run a bounded concurrent multi-user load test (Fabric Capacity Stress Test)
    LoadTest {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        /// Directory of .dax files or JSON playlist
        #[arg(long)]
        playlist: Option<PathBuf>,
        #[arg(long, default_value_t = 4)]
        users: usize,
        #[arg(long, default_value_t = 5)]
        iterations: usize,
        #[arg(long, default_value_t = 60)]
        max_secs: u64,
        #[arg(long, default_value_t = 0)]
        ramp_ms: u64,
        #[arg(long)]
        clear_cache: bool,
        #[arg(long)]
        json: bool,
    },
    /// Build DAX Measure Dependency & Blast-Radius Graph (live model or offline --tmdl)
    Lineage {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        tmdl: Option<PathBuf>,
        /// Optional measure name to focus upstream dependencies & downstream blast radius
        #[arg(long)]
        measure: Option<String>,
        /// Output raw Mermaid flowchart LR diagram
        #[arg(long)]
        mermaid: bool,
        #[arg(long)]
        json: bool,
    },
    /// Trace End-to-End Cross-Stack Lineage (SQL Warehouse/Lakehouse -> Views -> M/DirectLake -> Model Tables -> DAX Measures -> PBIP Report Visuals & Pages)
    E2eLineage {
        /// Saved Power BI connection name or ID (omit when using --tmdl/--pbip offline)
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Local PBIP project folder, .pbip file, or .SemanticModel TMDL folder (auto-discovers sibling .Report)
        #[arg(long)]
        tmdl: Option<PathBuf>,
        /// Optional explicit Power BI .Report folder (PBIR or classic report.json) or .pbix file
        #[arg(long)]
        report: Option<PathBuf>,
        /// Optional local Git repo folder (.ipynb, .py PySpark/DLT, .sql dbt/scripts, pipeline-content.json)
        #[arg(long)]
        repo: Option<PathBuf>,
        /// Discover live Power BI / Fabric Service reports bound to traced models (Fabric getDefinition + in-memory .pbix fallback)
        #[arg(long)]
        live_reports: bool,
        /// Discover upstream Copy Jobs, Notebooks, Pipelines, Stored Procs, Tasks, MatViews & Source Systems across all 13 engines
        #[arg(long)]
        upstream_code: bool,
        /// Bypass in-memory cache and re-fetch live reports & upstream code
        #[arg(long)]
        refresh_cache: bool,
        /// Auto-attach saved SQL connections referenced by Semantic Model partitions
        #[arg(long)]
        auto_attach_sql: bool,
        /// Optional output path to write a Shareable Offline Interactive HTML Lineage & Audit Pack (.html)
        #[arg(long)]
        html_out: Option<PathBuf>,
        /// Optional saved SQL connection (Fabric, Databricks, Snowflake, SQL Server, Athena, Postgres, BigQuery, DuckDB, etc.) to expand upstream SQL views & base tables
        #[arg(long)]
        sql_conn: Option<String>,
        /// Optional database/catalog override for --sql-conn
        #[arg(long)]
        sql_db: Option<String>,
        /// Repeatable multi-workspace SQL sources in `<conn>` or `<conn>:<database>` format (e.g. Bronze + Silver + Gold Lakehouses across different workspaces!)
        #[arg(long = "sql-source")]
        sql_sources: Vec<String>,
        /// Max SQL objects per SQL source. Use 0 for the complete catalog (default 60)
        #[arg(long, default_value_t = 60)]
        sql_max_objects: usize,
        /// Optional focus node (SQL table/view, model table, DAX measure, or report visual/page) for full blast radius
        #[arg(long)]
        focus: Option<String>,
        /// Output raw Mermaid flowchart LR diagram
        #[arg(long)]
        mermaid: bool,
        #[arg(long)]
        json: bool,
    },
    /// Cross-Platform DAX Measure Authoring Lite (TMDL or Live XMLA TMSL) with diff & 36-rule BPA pre-check (dry-run by default; pass --apply to write/deploy)
    EditMeasure {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        tmdl: Option<PathBuf>,
        #[arg(long)]
        table: String,
        #[arg(long)]
        measure: String,
        #[arg(long)]
        new_name: Option<String>,
        #[arg(long)]
        expression: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        format_string: Option<String>,
        #[arg(long)]
        display_folder: Option<String>,
        #[arg(long)]
        hidden: Option<bool>,
        /// Optimistic-concurrency revision token returned by dry-run preview (required when passing --apply)
        #[arg(long)]
        expected_revision: Option<String>,
        /// Apply edit atomically to TMDL or deploy via TMSL createOrReplace (omit for dry-run diff + BPA pre-check)
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Capture, list, or compare Model Memory & Schema Drift Snapshots
    Snapshot {
        /// Action: save | list | diff
        #[arg(long, default_value = "list")]
        action: String,
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        tmdl: Option<PathBuf>,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        after: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// View Power BI / Fabric Semantic Model refresh history
    Refreshes {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value_t = 20)]
        top: usize,
        #[arg(long)]
        json: bool,
    },
    /// Generate a unified Executive HTML Client Health Report (VertiPaq + BPA + optional .vpax diff)
    AuditReport {
        #[arg(long)]
        conn: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        vpax: Option<PathBuf>,
        #[arg(long)]
        tmdl: Option<PathBuf>,
        /// Optional baseline .vpax archive to include Before vs. After optimization diff
        #[arg(long)]
        baseline_vpax: Option<PathBuf>,
        #[arg(long)]
        title: Option<String>,
        /// Output .html file path
        #[arg(long)]
        out: PathBuf,
    },
}

fn build_ephemeral_profile(
    conn_opt: Option<&str>,
    workspace_opt: Option<&str>,
    model_opt: Option<&str>,
    dataset_id_opt: Option<&str>,
    local_port_opt: Option<u16>,
    find_conn: fn(&str) -> Result<ConnectionProfile, String>,
) -> Result<ConnectionProfile, String> {
    if streamline_core::headless_azure::enabled() && (conn_opt.is_none() || local_port_opt.is_some()) {
        return Err("Headless Azure requires a saved Power BI connection. Use --conn with a name or ID.".into());
    }
    if let Some(port) = local_port_opt {
        return Ok(ConnectionProfile {
            id: String::new(),
            name: format!("Local Power BI Desktop ({})", port),
            group: String::new(),
            engine: EngineKind::PowerBi,
            auth_mode: AuthMode::LocalDesktop,
            host: format!("127.0.0.1:{}", port),
            port,
            database: model_opt.unwrap_or("").to_string(),
            username: String::new(),
            password: String::new(),
            access_token: String::new(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: String::new(),
            workgroup: String::new(),
            s3_output_location: String::new(),
            result_fetcher: String::new(),
            account: String::new(),
            warehouse: String::new(),
            role: String::new(),
            schema_name: String::new(),
            http_path: String::new(),
            tenant_id: String::new(),
            aws_sso_start_url: String::new(),
            aws_sso_region: String::new(),
            aws_sso_account_id: String::new(),
            aws_sso_role_name: String::new(),
            file_path: String::new(),
            project_id: String::new(),
            location: String::new(),
            service_account_json: String::new(),
            google_client_id: String::new(),
            google_client_secret: String::new(),
            ssl_mode: String::new(),
            ssh_enabled: false,
            ssh_host: String::new(),
            ssh_port: 22,
            ssh_user: String::new(),
            ssh_password: String::new(),
            ssh_key_path: String::new(),
            ssh_passphrase: String::new(),
        });
    }

    if let Some(conn) = conn_opt {
        let mut p = find_conn(conn)?;
        if p.engine != EngineKind::PowerBi {
            return Err(format!(
                "Connection '{}' uses engine '{}', not 'power_bi'. Refused to route non-Power BI credentials to Power BI/XMLA.",
                p.name,
                p.engine.as_str()
            ));
        }
        if let Some(m) = model_opt {
            if !m.trim().is_empty() {
                if !p.database.trim().eq_ignore_ascii_case(m.trim()) && !p.catalog.trim().eq_ignore_ascii_case(m.trim()) {
                    p.catalog.clear();
                }
                p.database = m.trim().to_string();
            }
        }
        if let Some(ds) = dataset_id_opt {
            if !ds.trim().is_empty() {
                p.catalog = ds.trim().to_string();
            }
        }
        return Ok(p);
    }

    let ws = workspace_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Provide either --conn <saved_connection> or --workspace <name_or_id> (or --local-port <port>).".to_string())?;

    // Prevent loopback SSRF bypass via workspace="127.0.0.1:<port>" / "localhost:<port>"
    let ws_low = ws.to_ascii_lowercase();
    if ws_low == "localhost"
        || ws_low.starts_with("localhost:")
        || ws_low == "127.0.0.1"
        || ws_low.starts_with("127.0.0.1:")
        || ws_low.starts_with("[::1]")
        || ws_low.starts_with("::1")
    {
        return Err(
            "Loopback targets are not permitted in --workspace. Use --local-port <port> for local Power BI Desktop."
                .to_string(),
        );
    }

    let env_token = std::env::var("STREAMLINE_POWERBI_TOKEN").unwrap_or_default();
    let (auth_mode, access_token) = if !env_token.trim().is_empty() {
        (AuthMode::AccessToken, env_token.trim().to_string())
    } else {
        (AuthMode::AzureCli, String::new())
    };

    Ok(ConnectionProfile {
        id: String::new(),
        name: ws.to_string(),
        group: String::new(),
        engine: EngineKind::PowerBi,
        auth_mode,
        host: ws.to_string(),
        port: 443,
        database: model_opt.unwrap_or("").trim().to_string(),
        username: String::new(),
        password: String::new(),
        access_token,
        trust_server_certificate: false,
        aws_profile: String::new(),
        aws_region: String::new(),
        catalog: dataset_id_opt.unwrap_or("").trim().to_string(),
        workgroup: String::new(),
        s3_output_location: String::new(),
        result_fetcher: String::new(),
        account: String::new(),
        warehouse: String::new(),
        role: String::new(),
        schema_name: String::new(),
        http_path: String::new(),
        tenant_id: String::new(),
        aws_sso_start_url: String::new(),
        aws_sso_region: String::new(),
        aws_sso_account_id: String::new(),
        aws_sso_role_name: String::new(),
        file_path: String::new(),
        project_id: String::new(),
        location: String::new(),
        service_account_json: String::new(),
        google_client_id: String::new(),
        google_client_secret: String::new(),
        ssl_mode: String::new(),
        ssh_enabled: false,
        ssh_host: String::new(),
        ssh_port: 22,
        ssh_user: String::new(),
        ssh_password: String::new(),
        ssh_key_path: String::new(),
        ssh_passphrase: String::new(),
    })
}

fn read_dax_input(query: Option<String>, file: Option<PathBuf>) -> Result<String, String> {
    match (query, file) {
        (Some(q), _) => Ok(q),
        (None, Some(path)) => std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed reading DAX file {:?}: {}", path, e)),
        (None, None) => Err("Provide either --query <DAX> or --file <path.dax>.".to_string()),
    }
}

pub async fn run_dax_cli(
    cmd: DaxCommands,
    find_conn: fn(&str) -> Result<ConnectionProfile, String>,
) -> Result<(), String> {
    match cmd {
        DaxCommands::Models {
            conn,
            workspace,
            json: as_json,
        } => {
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                None,
                None,
                None,
                find_conn,
            )?;
            let models = powerbi::list_semantic_models(&p).await?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&models).unwrap());
            } else {
                for m in models {
                    println!(
                        "{}\t{}{}",
                        m.id,
                        m.name,
                        if m.duplicate_name { "  [DUPLICATE NAME]" } else { "" }
                    );
                }
            }
            Ok(())
        }
        DaxCommands::Schema {
            conn,
            workspace,
            model,
            tmdl,
            measures_only,
            json: as_json,
        } => {
            let schema = if let Some(tmdl_path) = tmdl {
                let path_str = tmdl_path.to_string_lossy().to_string();
                let (s, _) = tokio::task::spawn_blocking(move || powerbi::load_tmdl(&path_str))
                    .await
                    .map_err(|e| format!("TMDL load task failed: {}", e))??;
                s
            } else {
                let p = build_ephemeral_profile(
                    conn.as_deref(),
                    workspace.as_deref(),
                    model.as_deref(),
                    None,
                    None,
                    find_conn,
                )?;
                powerbi::load_schema(&p, &p.database).await?
            };
            if as_json {
                if measures_only {
                    println!("{}", serde_json::to_string_pretty(&schema.measures).unwrap());
                } else {
                    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
                }
            } else if measures_only {
                for m in &schema.measures {
                    println!("'{}'[{}] = {}", m.table_name, m.name, m.expression.trim());
                }
            } else {
                println!(
                    "Model: {} | Tables: {} | Columns: {} | Measures: {} | Relationships: {} | CalcGroups: {}",
                    schema.database_name,
                    schema.tables.len(),
                    schema.columns.len(),
                    schema.measures.len(),
                    schema.relationships.len(),
                    schema.calculation_groups.len()
                );
                for t in &schema.tables {
                    if t.is_private {
                        continue;
                    }
                    let cc = schema.columns.iter().filter(|c| c.table_name == t.name).count();
                    let mc = schema.measures.iter().filter(|m| m.table_name == t.name).count();
                    println!("  TABLE {} ({} cols, {} measures)", t.name, cc, mc);
                }
            }
            Ok(())
        }
        DaxCommands::Query {
            conn,
            workspace,
            model,
            dataset_id,
            local_port,
            query,
            file,
            param,
            max_rows,
            timings,
            plan,
            allow_write,
            json: as_json,
        } => {
            let raw_dax = read_dax_input(query, file)?;
            let dax = if param.is_empty() {
                raw_dax
            } else {
                let mut parsed_params = Vec::with_capacity(param.len());
                for p_arg in &param {
                    parsed_params.push(streamline_dax::params::parse_cli_param_arg(p_arg)?);
                }
                powerbi::bind_dax_parameters(&raw_dax, &parsed_params)?
            };
            if !allow_write {
                streamline_dax::safety::validate_read_only_dax(&dax)?;
            }
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                dataset_id.as_deref(),
                local_port,
                find_conn,
            )?;
            let res = powerbi::execute_query(&p, Some(&p.database), &dax, max_rows, timings, plan)
                .await?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap());
            } else {
                if let Some(grid) = res.result_sets.first() {
                    let hdr: Vec<&str> = grid.columns.iter().map(|c| c.name.as_str()).collect();
                    println!("{}", hdr.join("\t"));
                    for row in &grid.rows {
                        let vals: Vec<&str> =
                            row.iter().map(|c| c.as_deref().unwrap_or("NULL")).collect();
                        println!("{}", vals.join("\t"));
                    }
                }
                for m in &res.messages {
                    eprintln!("[{}] {}", m.level, m.text);
                }
            }
            Ok(())
        }
        DaxCommands::Vertipaq {
            conn,
            workspace,
            model,
            with_data_stats,
            batch_size,
            export_vpax,
            html,
            top,
            json: as_json,
        } => {
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let opts = VertiPaqOptions {
                read_stats_from_data: with_data_stats,
                stats_column_batch_size: batch_size,
                sample_referential_integrity_violations: 5,
            };
            let report =
                powerbi::analyze_vertipaq(&p, Some(&p.database), &opts, export_vpax.as_deref())
                    .await?;
            if let Some(html_path) = html {
                let bpa = streamline_dax::DaxEngine::run_bpa(None, Some(&report), "live", None);
                let input = AuditHtmlReportInput {
                    title: format!("VertiPaq Health Report — {}", report.summary.model_name),
                    model_name: report.summary.model_name.clone(),
                    generated_at_utc: powerbi::now_utc_rfc3339(),
                    vertipaq: Some(report.clone()),
                    bpa: Some(bpa),
                    vpax_diff: None,
                };
                let bytes = powerbi::write_audit_html_report(&input, &html_path.to_string_lossy())?;
                eprintln!("Wrote HTML health report ({} bytes) -> {}", bytes, html_path.display());
            }
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                let mb = report.summary.total_size_bytes as f64 / (1024.0 * 1024.0);
                println!(
                    "VertiPaq Analyzer — {} | Total: {:.2} MB | Tables: {} | Columns: {} | Measures: {} | Collected in {} ms",
                    report.summary.model_name,
                    mb,
                    report.summary.table_count,
                    report.summary.column_count,
                    report.summary.measure_count,
                    report.summary.collection_ms
                );
                println!("\nTop Tables:");
                for t in report.tables.iter().take(top) {
                    println!(
                        "  {:36} {:>10} rows | {:>8.2} MB ({:>5.1}%)",
                        t.table_name,
                        t.row_count,
                        t.total_size_bytes as f64 / (1024.0 * 1024.0),
                        t.pct_of_model
                    );
                }
                println!("\nTop Columns:");
                for c in report.columns.iter().take(top) {
                    println!(
                        "  {}.{:30} {:>10} card | {:>8.2} MB ({:>5.1}%) [{}]",
                        c.table_name,
                        c.column_name,
                        c.cardinality,
                        c.total_size_bytes as f64 / (1024.0 * 1024.0),
                        c.pct_of_model,
                        c.encoding
                    );
                }
                if !report.diagnostics.is_empty() {
                    println!("\nDiagnostics ({}):", report.diagnostics.len());
                    for d in &report.diagnostics {
                        println!("  [{}] {} — {} -> {}", d.severity.to_uppercase(), d.object, d.message, d.recommendation);
                    }
                }
                if let Some(vpax) = export_vpax {
                    eprintln!("Exported .vpax archive to {:?}", vpax);
                }
            }
            Ok(())
        }
        DaxCommands::Benchmark {
            conn,
            workspace,
            model,
            query,
            file,
            name,
            cold,
            warm,
            no_timings,
            json: as_json,
        } => {
            let dax = read_dax_input(query, file)?;
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let cfg = BenchmarkConfig {
                cold_runs: cold,
                warm_runs: warm,
                collect_server_timings: !no_timings,
                max_rows: 10_000,
            };
            let report =
                powerbi::benchmark_query(&p, Some(&p.database), &name, &dax, &cfg).await?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!("Benchmark: {} (Model: {})", report.query_name, report.model);
                if let Some(c) = &report.cold_stats {
                    println!(
                        "  COLD ({} runs): min={}ms median={:.1}ms p95={:.1}ms max={}ms | avg FE={:?}ms SE={:?}ms DQ={:?}ms | CALLBACKDATAID runs={}",
                        c.count, c.min_ms, c.median_ms, c.p95_ms, c.max_ms, c.avg_fe_ms, c.avg_se_ms, c.avg_dq_ms, c.callback_data_id_runs
                    );
                }
                if let Some(w) = &report.warm_stats {
                    println!(
                        "  WARM ({} runs): min={}ms median={:.1}ms p95={:.1}ms max={}ms | avg FE={:?}ms SE={:?}ms DQ={:?}ms | CALLBACKDATAID runs={}",
                        w.count, w.min_ms, w.median_ms, w.p95_ms, w.max_ms, w.avg_fe_ms, w.avg_se_ms, w.avg_dq_ms, w.callback_data_id_runs
                    );
                }
            }
            Ok(())
        }
        DaxCommands::BenchmarkGroup {
            conn,
            workspace,
            model,
            dir_or_json,
            cold,
            warm,
            no_timings,
            json: as_json,
        } => {
            let queries = load_query_group(&dir_or_json)?;
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let cfg = BenchmarkConfig {
                cold_runs: cold,
                warm_runs: warm,
                collect_server_timings: !no_timings,
                max_rows: 10_000,
            };
            let report = powerbi::benchmark_group(&p, Some(&p.database), &queries, &cfg).await?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                println!("Query-Group Benchmark ({} queries on {}):", report.total_queries, report.model);
                for r in &report.results {
                    let cold_med = r.cold_stats.as_ref().map(|s| s.median_ms).unwrap_or(0.0);
                    let warm_med = r.warm_stats.as_ref().map(|s| s.median_ms).unwrap_or(0.0);
                    println!("  {:32} cold_med={:>7.1}ms  warm_med={:>7.1}ms", r.query_name, cold_med, warm_med);
                }
            }
            Ok(())
        }
        DaxCommands::Format {
            query,
            file,
            in_place,
        } => {
            let raw = read_dax_input(query, file.clone())?;
            let formatted = powerbi::format_dax(&raw);
            if in_place {
                let path = file.ok_or_else(|| "--in-place requires --file <path.dax>.".to_string())?;
                std::fs::write(&path, format!("{}\n", formatted))
                    .map_err(|e| format!("Failed writing {:?}: {}", path, e))?;
                eprintln!("Formatted {:?}", path);
            } else {
                println!("{}", formatted);
            }
            Ok(())
        }
        DaxCommands::Refresh {
            conn,
            workspace,
            model,
            refresh_type,
            table,
            allow_write,
        } => {
            if !allow_write {
                return Err("Model refresh is write-gated. Pass --allow-write to confirm.".to_string());
            }
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let msg = powerbi::refresh_model(&p, Some(&p.database), &refresh_type, &table).await?;
            println!("{}", msg);
            Ok(())
        }
        DaxCommands::LocalDesktop { json: as_json } => {
            let instances = powerbi::discover_local_desktop();
            if as_json {
                println!("{}", serde_json::to_string_pretty(&instances).unwrap());
            } else if instances.is_empty() {
                println!("No local Power BI Desktop Analysis Services instances detected.");
            } else {
                for inst in instances {
                    println!("localhost:{}\t{}\t(pid={:?})", inst.port, inst.instance_name, inst.pid);
                }
            }
            Ok(())
        }
        DaxCommands::ImportVpax {
            file,
            top,
            json: as_json,
        } => {
            let rep = powerbi::import_vpax(&file.to_string_lossy())?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Imported VPAX: {} — Total {:.2} MB | Tables: {} | Columns: {} | Measures: {}",
                    rep.summary.model_name,
                    rep.summary.total_size_bytes as f64 / (1024.0 * 1024.0),
                    rep.summary.table_count,
                    rep.summary.column_count,
                    rep.summary.measure_count
                );
                for t in rep.tables.iter().take(top) {
                    println!(
                        "  {:36} {:>10} rows  {:>8.2} MB ({:>5.1}%)",
                        t.table_name,
                        t.row_count,
                        t.total_size_bytes as f64 / (1024.0 * 1024.0),
                        t.pct_of_model
                    );
                }
            }
            Ok(())
        }
        DaxCommands::AllQueries {
            conn,
            workspace,
            model,
            duration,
            max_events,
            all_models,
            json: as_json,
        } => {
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let events = powerbi::capture_all_queries(
                &p,
                Some(&p.database),
                duration.clamp(3, 90),
                max_events.clamp(1, 2000),
                !all_models,
                false,
                cancel,
            )
            .await?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&events).map_err(|e| e.to_string())?
                );
            } else if events.is_empty() {
                println!("No queries captured during {}s window.", duration);
            } else {
                for ev in events {
                    let preview: String = ev
                        .query_text
                        .replace('\r', " ")
                        .replace('\n', " ")
                        .chars()
                        .take(120)
                        .collect();
                    println!(
                        "{}  {:>6}ms  {:14}  {:20}  {}",
                        ev.start_time, ev.duration_ms, ev.event_subclass, ev.user, preview
                    );
                }
            }
            Ok(())
        }
        DaxCommands::DiffVpax {
            before,
            after,
            html,
            json: as_json,
        } => {
            let b_str = before.to_string_lossy().to_string();
            let a_str = after.to_string_lossy().to_string();
            let diff = tokio::task::spawn_blocking(move || powerbi::diff_vpax_files(&b_str, &a_str))
                .await
                .map_err(|e| format!("VPAX diff task failed: {}", e))??;
            if let Some(html_path) = html {
                let input = AuditHtmlReportInput {
                    title: format!("VPAX Optimization Diff — {}", diff.summary.after_model),
                    model_name: diff.summary.after_model.clone(),
                    generated_at_utc: powerbi::now_utc_rfc3339(),
                    vertipaq: None,
                    bpa: None,
                    vpax_diff: Some(diff.clone()),
                };
                let bytes = powerbi::write_audit_html_report(&input, &html_path.to_string_lossy())?;
                eprintln!("Wrote HTML diff report ({} bytes) -> {}", bytes, html_path.display());
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&diff).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "VPAX Diff: {} -> {} | Size: {:.2} MB -> {:.2} MB ({:+.2} MB / {:+.1}%)",
                    diff.summary.before_model,
                    diff.summary.after_model,
                    diff.summary.before_size_bytes as f64 / 1_048_576.0,
                    diff.summary.after_size_bytes as f64 / 1_048_576.0,
                    diff.summary.size_delta_bytes as f64 / 1_048_576.0,
                    diff.summary.size_delta_pct
                );
                println!(
                    "Diagnostics: {} resolved, {} added | Measures changed: {}",
                    diff.summary.diagnostics_resolved,
                    diff.summary.diagnostics_added,
                    diff.measures.len()
                );
                for t in diff.tables.iter().filter(|t| t.status != "unchanged").take(15) {
                    println!(
                        "  TABLE {:32} [{:7}] {:+8.2} MB ({:+.1}%) | rows {:+}",
                        t.table_name,
                        t.status,
                        t.bytes_delta as f64 / 1_048_576.0,
                        t.bytes_delta_pct,
                        t.rows_delta
                    );
                }
            }
            Ok(())
        }
        DaxCommands::Bpa {
            conn,
            workspace,
            model,
            vpax,
            tmdl,
            min_severity,
            fail_on,
            html,
            json: as_json,
        } => {
            if let Some(ref ms) = min_severity {
                streamline_dax::bpa::validate_severity(ms)?;
            }
            if let Some(ref fo) = fail_on {
                streamline_dax::bpa::validate_severity(fo)?;
            }
            let min_sev = min_severity.clone();
            let (report, vp_opt) = if let Some(tmdl_path) = tmdl {
                let p_str = tmdl_path.to_string_lossy().to_string();
                let ms = min_sev.clone();
                tokio::task::spawn_blocking(move || {
                    let (schema, vp) = powerbi::load_tmdl(&p_str)?;
                    let rep = streamline_dax::DaxEngine::run_bpa(
                        Some(&schema),
                        Some(&vp),
                        "tmdl",
                        ms.as_deref(),
                    );
                    Ok::<_, String>((rep, Some(vp)))
                })
                .await
                .map_err(|e| format!("BPA TMDL task failed: {}", e))??
            } else if let Some(vpax_path) = vpax {
                let p_str = vpax_path.to_string_lossy().to_string();
                let ms = min_sev.clone();
                tokio::task::spawn_blocking(move || {
                    let vp = powerbi::import_vpax(&p_str)?;
                    let rep = streamline_dax::DaxEngine::run_bpa(
                        None,
                        Some(&vp),
                        "vpax",
                        ms.as_deref(),
                    );
                    Ok::<_, String>((rep, Some(vp)))
                })
                .await
                .map_err(|e| format!("BPA VPAX task failed: {}", e))??
            } else {
                let p = build_ephemeral_profile(
                    conn.as_deref(),
                    workspace.as_deref(),
                    model.as_deref(),
                    None,
                    None,
                    find_conn,
                )?;
                let rep = powerbi::run_bpa_live(&p, Some(&p.database), min_sev.as_deref()).await?;
                (rep, None)
            };

            if let Some(html_path) = html {
                let input = AuditHtmlReportInput {
                    title: format!("Best Practice Analyzer — {}", report.model_name),
                    model_name: report.model_name.clone(),
                    generated_at_utc: powerbi::now_utc_rfc3339(),
                    vertipaq: vp_opt,
                    bpa: Some(report.clone()),
                    vpax_diff: None,
                };
                let bytes = powerbi::write_audit_html_report(&input, &html_path.to_string_lossy())?;
                eprintln!("Wrote HTML BPA report ({} bytes) -> {}", bytes, html_path.display());
            }

            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "BPA — {} [{}] | Health Score: {}/100 | Errors: {} | Warnings: {} | Info: {}",
                    report.model_name,
                    report.source_kind,
                    report.health_score,
                    report.error_count,
                    report.warning_count,
                    report.info_count
                );
                for f in &report.findings {
                    println!(
                        "  [{:7}] [{}] {} — {}: {}",
                        f.severity.to_uppercase(),
                        f.category,
                        f.rule_id,
                        f.object_name,
                        f.message
                    );
                }
            }

            if let Some(threshold) = fail_on {
                if streamline_dax::bpa::exceeds_fail_threshold(&report, &threshold)? {
                    return Err(format!(
                        "BPA gate failed: findings detected at or above '{}' severity (errors={}, warnings={}, info={}).",
                        threshold, report.error_count, report.warning_count, report.info_count
                    ));
                }
            }
            Ok(())
        }
        DaxCommands::LoadTest {
            conn,
            workspace,
            model,
            query,
            file,
            playlist,
            users,
            iterations,
            max_secs,
            ramp_ms,
            clear_cache,
            json: as_json,
        } => {
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let queries = if let Some(pl) = playlist {
                load_query_group(&pl)?
            } else {
                let dax = read_dax_input(query, file)?;
                vec![QueryGroupItem {
                    name: "Query 1".to_string(),
                    query: dax,
                }]
            };
            let cfg = LoadTestConfig {
                virtual_users: users,
                iterations_per_user: iterations,
                max_duration_secs: max_secs,
                ramp_up_ms: ramp_ms,
                clear_cache_before: clear_cache,
                max_rows: 500,
                queries,
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let rep = powerbi::run_load_test(&p, Some(&p.database), &cfg, cancel).await?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Load Test — {} | {} users | {}/{} ok ({} failed, {} 429 throttled) | {:.2} q/s | p50={:.0}ms p95={:.0}ms p99={:.0}ms max={}ms",
                    rep.model,
                    rep.virtual_users,
                    rep.succeeded,
                    rep.total_executions,
                    rep.failed,
                    rep.throttled_429,
                    rep.queries_per_sec,
                    rep.p50_ms,
                    rep.p95_ms,
                    rep.p99_ms,
                    rep.max_ms
                );
            }
            Ok(())
        }
        DaxCommands::Lineage {
            conn,
            workspace,
            model,
            tmdl,
            measure,
            mermaid,
            json: as_json,
        } => {
            let graph = if let Some(tmdl_path) = tmdl {
                let p_str = tmdl_path.to_string_lossy().to_string();
                let m_opt = measure.clone();
                tokio::task::spawn_blocking(move || {
                    powerbi::measure_lineage_tmdl(&p_str, m_opt.as_deref())
                })
                .await
                .map_err(|e| format!("TMDL lineage task failed: {}", e))??
            } else {
                let p = build_ephemeral_profile(
                    conn.as_deref(),
                    workspace.as_deref(),
                    model.as_deref(),
                    None,
                    None,
                    find_conn,
                )?;
                powerbi::measure_lineage_live(&p, Some(&p.database), measure.as_deref()).await?
            };
            if mermaid {
                println!("{}", graph.mermaid);
            } else if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?
                );
            } else {
                println!(
                    "Measure Lineage — {} | Focus: {} | Upstream: {} | Downstream (Blast Radius): {} | Nodes: {} | Edges: {}{}",
                    graph.model_name,
                    graph.focus_measure.as_deref().unwrap_or("(Full Model)"),
                    graph.upstream_count,
                    graph.downstream_count,
                    graph.nodes.len(),
                    graph.edges.len(),
                    if graph.has_cycles { " [CYCLES DETECTED]" } else { "" }
                );
                for n in &graph.nodes {
                    println!(
                        "  [{:10}] {:7} {} ({})",
                        n.role.to_uppercase(),
                        n.node_type,
                        n.label,
                        n.table_name
                    );
                }
            }
            Ok(())
        }
        DaxCommands::Refreshes {
            conn,
            workspace,
            model,
            top,
            json: as_json,
        } => {
            let p = build_ephemeral_profile(
                conn.as_deref(),
                workspace.as_deref(),
                model.as_deref(),
                None,
                None,
                find_conn,
            )?;
            let items = powerbi::get_refresh_history(&p, Some(&p.database), top).await?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?
                );
            } else if items.is_empty() {
                println!("No refresh history entries returned.");
            } else {
                for r in items {
                    println!(
                        "{:10}  {:14}  {}  {:>5}s  {}",
                        r.status,
                        r.refresh_type,
                        r.start_time,
                        r.duration_secs.map(|d| d.to_string()).unwrap_or_else(|| "-".into()),
                        r.error_message
                    );
                }
            }
            Ok(())
        }
        DaxCommands::AuditReport {
            conn,
            workspace,
            model,
            vpax,
            tmdl,
            baseline_vpax,
            title,
            out,
        } => {
            let (vp_opt, bpa_rep, model_name) = if let Some(tmdl_path) = tmdl {
                let p_str = tmdl_path.to_string_lossy().to_string();
                let (schema, vp) = tokio::task::spawn_blocking(move || powerbi::load_tmdl(&p_str))
                    .await
                    .map_err(|e| format!("TMDL load task failed: {}", e))??;
                let bpa =
                    streamline_dax::DaxEngine::run_bpa(Some(&schema), Some(&vp), "tmdl", None);
                let mn = schema.database_name.clone();
                (Some(vp), bpa, mn)
            } else if let Some(vpax_path) = vpax {
                let p_str = vpax_path.to_string_lossy().to_string();
                let vp = tokio::task::spawn_blocking(move || powerbi::import_vpax(&p_str))
                    .await
                    .map_err(|e| format!("VPAX load task failed: {}", e))??;
                let bpa = streamline_dax::DaxEngine::run_bpa(None, Some(&vp), "vpax", None);
                let mn = vp.summary.model_name.clone();
                (Some(vp), bpa, mn)
            } else {
                let p = build_ephemeral_profile(
                    conn.as_deref(),
                    workspace.as_deref(),
                    model.as_deref(),
                    None,
                    None,
                    find_conn,
                )?;
                let schema = powerbi::load_schema(&p, &p.database).await?;
                let vp = powerbi::analyze_vertipaq(
                    &p,
                    Some(&p.database),
                    &VertiPaqOptions::default(),
                    None,
                )
                .await
                .ok();
                let bpa = streamline_dax::DaxEngine::run_bpa(
                    Some(&schema),
                    vp.as_ref(),
                    "live",
                    None,
                );
                let mn = schema.database_name.clone();
                (vp, bpa, mn)
            };

            let vpax_diff = if let (Some(base_p), Some(cur_vp)) = (baseline_vpax, vp_opt.as_ref()) {
                let b_str = base_p.to_string_lossy().to_string();
                let base_vp = tokio::task::spawn_blocking(move || powerbi::import_vpax(&b_str))
                    .await
                    .map_err(|e| format!("Baseline VPAX load task failed: {}", e))??;
                Some(powerbi::diff_vpax_reports(&base_vp, cur_vp))
            } else {
                None
            };

            let input = AuditHtmlReportInput {
                title: title.unwrap_or_else(|| format!("Semantic Model Health Report — {}", model_name)),
                model_name,
                generated_at_utc: powerbi::now_utc_rfc3339(),
                vertipaq: vp_opt,
                bpa: Some(bpa_rep),
                vpax_diff,
            };
            let bytes = powerbi::write_audit_html_report(&input, &out.to_string_lossy())?;
            println!("Generated HTML Client Health Report ({} bytes) -> {}", bytes, out.display());
            Ok(())
        }
        DaxCommands::E2eLineage {
            conn,
            workspace,
            model,
            tmdl,
            report,
            repo,
            live_reports,
            upstream_code,
            refresh_cache,
            auto_attach_sql,
            html_out,
            sql_conn,
            sql_db,
            sql_sources,
            sql_max_objects,
            focus,
            mermaid,
            json: as_json,
        } => {
            let pbi_sources = if tmdl.is_none() && (conn.is_some() || workspace.is_some()) {
                let p = build_ephemeral_profile(
                    conn.as_deref(),
                    workspace.as_deref(),
                    model.as_deref(),
                    None,
                    None,
                    find_conn,
                )?;
                let db = model.clone().unwrap_or_else(|| p.database.clone());
                vec![streamline_core::models::SqlLineageSource {
                    profile: p,
                    database: db,
                }]
            } else {
                Vec::new()
            };
            let mut resolved_sql_sources: Vec<streamline_core::models::SqlLineageSource> = Vec::new();
            if let Some(ref sc) = sql_conn {
                let sp = find_conn(sc)?;
                let db = sql_db.clone().unwrap_or_else(|| sp.database.clone());
                resolved_sql_sources.push(streamline_core::models::SqlLineageSource {
                    profile: sp,
                    database: db,
                });
            }
            for raw in &sql_sources {
                let (cname, db_override) = match raw.split_once(':') {
                    Some((c, d)) => (c.trim(), Some(d.trim().to_string())),
                    None => (raw.trim(), None),
                };
                if cname.is_empty() {
                    continue;
                }
                let sp = find_conn(cname)?;
                let db = db_override
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| sp.database.clone());
                resolved_sql_sources.push(streamline_core::models::SqlLineageSource {
                    profile: sp,
                    database: db,
                });
            }
            let tmdl_str = tmdl.as_ref().map(|p| p.to_string_lossy().to_string());
            let rep_str = report.as_ref().map(|p| p.to_string_lossy().to_string());
            let repo_str = repo.as_ref().map(|p| p.to_string_lossy().to_string());
            let opts = streamline_core::models::E2eTraceOptions {
                include_live_reports: live_reports,
                include_upstream_code: upstream_code,
                force_refresh_cache: refresh_cache,
                repo_path: repo_str,
                auto_attach_sql,
            };
            let graph = powerbi::build_e2e_lineage_with_options(
                &pbi_sources,
                tmdl_str.as_deref(),
                rep_str.as_deref(),
                &resolved_sql_sources,
                sql_max_objects,
                focus.as_deref(),
                &opts,
            )
            .await?;

            if let Some(ref out_p) = html_out {
                let bytes = powerbi::write_e2e_lineage_html_pack(&graph, &out_p.to_string_lossy())?;
                eprintln!("Saved Offline Interactive HTML Lineage Pack ({} bytes) -> {}", bytes, out_p.display());
            }

            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?
                );
            } else if mermaid {
                println!("{}", graph.mermaid);
            } else {
                println!(
                    "End-to-End Lineage: {} | {} nodes, {} edges (upstream: {}, downstream: {})",
                    graph.title,
                    graph.nodes.len(),
                    graph.edges.len(),
                    graph.upstream_count,
                    graph.downstream_count
                );
                for (stage, label) in [
                    ("source_system", "Source Systems"),
                    ("upstream_code", "Jobs/Code"),
                    ("sql_table", "SQL Tables"),
                    ("sql_view", "SQL Views"),
                    ("upstream_model", "Upstream Models"),
                    ("pbi_table", "Model Tables"),
                    ("dax_measure", "DAX Measures"),
                    ("report_page", "Report Pages"),
                    ("report_visual", "Report Visuals"),
                ] {
                    if let Some(&cnt) = graph.stage_counts.get(stage) {
                        println!("  {:16} {}", label, cnt);
                    }
                }
                if let Some(coverage) = &graph.fabric_coverage {
                    println!("  {}", coverage.summary());
                }
                if let Some(ref audit) = graph.unused_audit {
                    println!(
                        "  Unused Audit:    {} unused measure(s) / {}, {} orphan column(s) / {} ({} report(s))",
                        audit.unused_measures.len(),
                        audit.total_measures,
                        audit.unused_columns.len(),
                        audit.total_columns,
                        audit.reports_scanned
                    );
                }
                if !graph.auto_attached_sql_sources.is_empty() {
                    println!("  Auto-Attach SQL: {}", graph.auto_attached_sql_sources.join(", "));
                }
                if !graph.runtime_lineage_sources.is_empty() {
                    println!("  Runtime Catalog: {}", graph.runtime_lineage_sources.join(", "));
                }
                if !graph.column_lineage.is_empty() {
                    println!("  Column Lineage:  {} column edge(s)", graph.column_lineage.len());
                }
                for h in &graph.auth_expired_connections {
                    eprintln!(
                        "AUTH EXPIRED: {} ({}) — re-authenticate and retry.",
                        h.conn_name, h.auth_mode
                    );
                }
                for w in &graph.warnings {
                    eprintln!("WARN: {}", w);
                }
            }
            Ok(())
        }
        DaxCommands::EditMeasure {
            conn,
            workspace,
            model,
            tmdl,
            table,
            measure,
            new_name,
            expression,
            description,
            format_string,
            display_folder,
            hidden,
            expected_revision,
            apply,
            json: as_json,
        } => {
            let pbi_profile = if tmdl.is_none() {
                Some(build_ephemeral_profile(
                    conn.as_deref(),
                    workspace.as_deref(),
                    model.as_deref(),
                    None,
                    None,
                    find_conn,
                )?)
            } else {
                None
            };
            let tmdl_str = tmdl.as_ref().map(|p| p.to_string_lossy().to_string());
            let spec = streamline_dax::models::MeasureEditSpec {
                table_name: table,
                measure_name: measure,
                new_name,
                expression,
                description,
                format_string,
                display_folder,
                is_hidden: hidden,
                expected_revision,
            };
            if apply {
                let res = powerbi::apply_measure_edit(
                    pbi_profile.as_ref(),
                    model.as_deref(),
                    tmdl_str.as_deref(),
                    &spec,
                )
                .await?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res).map_err(|e| e.to_string())?);
                } else {
                    println!("{}", res.message);
                }
            } else {
                let prev = powerbi::preview_measure_edit(
                    pbi_profile.as_ref(),
                    model.as_deref(),
                    tmdl_str.as_deref(),
                    &spec,
                )
                .await?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&prev).map_err(|e| e.to_string())?);
                } else {
                    println!("DRY-RUN PREVIEW ({}): {}", prev.target_kind, prev.target_location);
                    println!("Base Revision: {}", prev.base_revision);
                    println!(
                        "BPA Health: {}/100 -> {}/100 (+{} new, -{} resolved)",
                        prev.bpa_before_score,
                        prev.bpa_after_score,
                        prev.bpa_new_findings.len(),
                        prev.bpa_resolved_findings.len()
                    );
                    println!("{}", prev.unified_diff);
                    println!(
                        "Pass --apply --expected-revision {} to write atomically to TMDL or deploy via XMLA TMSL.",
                        prev.base_revision
                    );
                }
            }
            Ok(())
        }
        DaxCommands::Snapshot {
            action,
            conn,
            workspace,
            model,
            tmdl,
            before,
            after,
            json: as_json,
        } => {
            match action.trim().to_ascii_lowercase().as_str() {
                "save" => {
                    let pbi_profile = if tmdl.is_none() {
                        Some(build_ephemeral_profile(
                            conn.as_deref(),
                            workspace.as_deref(),
                            model.as_deref(),
                            None,
                            None,
                            find_conn,
                        )?)
                    } else {
                        None
                    };
                    let tmdl_str = tmdl.as_ref().map(|p| p.to_string_lossy().to_string());
                    let snap = powerbi::capture_and_save_snapshot(
                        pbi_profile.as_ref(),
                        model.as_deref(),
                        tmdl_str.as_deref(),
                    )
                    .await?;
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())?);
                    } else {
                        println!(
                            "Saved snapshot {} for '{}' ({} bytes, BPA {:?}/100)",
                            snap.id, snap.model_name, snap.total_size_bytes, snap.bpa_health_score
                        );
                    }
                }
                "diff" => {
                    let b_id = before.ok_or_else(|| "--before <snapshot_id> is required for diff.".to_string())?;
                    let a_id = after.ok_or_else(|| "--after <snapshot_id> is required for diff.".to_string())?;
                    let b = streamline_core::snapshots::load_snapshot_by_id(&b_id)?;
                    let a = streamline_core::snapshots::load_snapshot_by_id(&a_id)?;
                    let diff = streamline_core::snapshots::diff_snapshots(&b, &a);
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&diff).map_err(|e| e.to_string())?);
                    } else {
                        println!(
                            "Drift '{}': size {:+} bytes ({:+.1}%), {} table delta(s), {} schema/DAX delta(s)",
                            diff.model_name,
                            diff.size_delta_bytes,
                            diff.size_delta_pct,
                            diff.table_drifts.len(),
                            diff.schema_drifts.len()
                        );
                    }
                }
                _ => {
                    let list = streamline_core::snapshots::list_snapshots(model.as_deref())?;
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?);
                    } else {
                        for s in list {
                            println!(
                                "{}  {:24}  {:>12} B  BPA:{:?}",
                                s.id, s.model_name, s.total_size_bytes, s.bpa_health_score
                            );
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

fn load_query_group(path: &PathBuf) -> Result<Vec<QueryGroupItem>, String> {
    const MAX_DAX_FILE_BYTES: u64 = 1024 * 1024;
    const MAX_JSON_FILE_BYTES: u64 = 5 * 1024 * 1024;
    const MAX_GROUP_FILES: usize = 200;

    let root_meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Failed inspecting {:?}: {}", path, e))?;
    if root_meta.file_type().is_symlink() {
        return Err(format!("Refused symlink query-group path {:?}.", path));
    }

    if root_meta.is_dir() {
        let mut candidate_paths = Vec::new();
        let entries = std::fs::read_dir(path)
            .map_err(|e| format!("Failed reading directory {:?}: {}", path, e))?;
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_DAX_FILE_BYTES {
                continue;
            }
            if p.extension()
                .and_then(|s| s.to_str())
                .map(|e| e.eq_ignore_ascii_case("dax"))
                .unwrap_or(false)
            {
                candidate_paths.push(p);
            }
        }
        candidate_paths.sort();
        if candidate_paths.len() > MAX_GROUP_FILES {
            return Err(format!(
                "Query-group directory contains {} .dax files (max {}).",
                candidate_paths.len(),
                MAX_GROUP_FILES
            ));
        }
        let mut items = Vec::with_capacity(candidate_paths.len());
        for p in candidate_paths {
            let name = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("query")
                .to_string();
            let query = std::fs::read_to_string(&p)
                .map_err(|e| format!("Failed reading {:?}: {}", p, e))?;
            items.push(QueryGroupItem { name, query });
        }
        if items.is_empty() {
            return Err(format!("No .dax files found in {:?}", path));
        }
        return Ok(items);
    }

    if root_meta.len() > MAX_JSON_FILE_BYTES {
        return Err("Refused query-group JSON exceeding 5 MB limit.".to_string());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed reading query-group JSON {:?}: {}", path, e))?;
    let items = serde_json::from_str::<Vec<QueryGroupItem>>(&raw)
        .map_err(|e| format!("Invalid query-group JSON (expected array of {{name, query}}): {}", e))?;
    if items.len() > MAX_GROUP_FILES {
        return Err(format!(
            "Query-group JSON contains {} queries (max {}).",
            items.len(),
            MAX_GROUP_FILES
        ));
    }
    Ok(items)
}

// ---------------- MCP Tools Schema & Dispatch ----------------

pub fn dax_mcp_tools_schema(allow_write: bool) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "dax_list_models",
            "description": "List Semantic Models in a Power BI / Fabric workspace (returns Dataset GUIDs and flags duplicate display names).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Saved Power BI connection name/ID (optional if workspace is given)" },
                    "workspace": { "type": "string", "description": "Workspace name, GUID, or powerbi:// XMLA URI" }
                }
            }
        }),
        json!({
            "name": "dax_schema",
            "description": "Retrieve complete Semantic Model metadata via $SYSTEM.TMSCHEMA_* DMVs (or offline PBIP/TMDL folder via tmdl_path): tables, columns, measures (with DAX expressions & format strings), relationships, partitions, and calculation groups.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string", "description": "Semantic Model name (required unless tmdl_path is given)" },
                    "tmdl_path": { "type": "string", "description": "Optional offline PBIP / .SemanticModel / TMDL folder path" }
                }
            }
        }),
        json!({
            "name": "dax_query",
            "description": "Execute a read-only DAX query (EVALUATE / DEFINE) or $SYSTEM.* DMV against Power BI / Fabric XMLA, Pro REST fallback, or local Power BI Desktop. Supports @ParamName binding via parameters, Server Timings, and Query Plans.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "dataset_id": { "type": "string", "description": "Optional Dataset GUID for workspaces with duplicate model names" },
                    "local_port": { "type": "integer", "description": "Optional local Power BI Desktop TCP port" },
                    "query": { "type": "string", "description": "DAX query (EVALUATE ...) or DMV" },
                    "parameters": {
                        "type": "array",
                        "description": "Optional typed @ParamName bindings for parameterized DAX queries",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "value": { "type": "string" },
                                "data_type": { "type": "string", "enum": ["string", "integer", "decimal", "boolean", "date", "raw"] }
                            },
                            "required": ["name", "value"]
                        }
                    },
                    "max_rows": { "type": "integer", "default": 500 },
                    "server_timings": { "type": "boolean", "default": false },
                    "query_plan": { "type": "boolean", "default": false }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "dax_vertipaq",
            "description": "Run pure-Rust VertiPaq Analyzer against a Power BI / Fabric Semantic Model (fast <2s DMV-only by default; returns total size, table/column memory, cardinality, encoding, best-practice diagnostics, and optionally exports a .vpax archive).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "with_data_stats": { "type": "boolean", "default": false },
                    "export_vpax_path": { "type": "string", "description": "Optional path to save .vpax ZIP archive" }
                },
                "required": ["model"]
            }
        }),
        json!({
            "name": "dax_benchmark",
            "description": "Benchmark a DAX query with ClearCache + cold/warm runs, reporting min/median/p95/max Total, Formula Engine (FE), Storage Engine (SE), DirectQuery ms, SE query count, cache hits, and CALLBACKDATAID flags.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "query": { "type": "string" },
                    "query_name": { "type": "string", "default": "Query" },
                    "cold_runs": { "type": "integer", "default": 2 },
                    "warm_runs": { "type": "integer", "default": 3 },
                    "collect_server_timings": { "type": "boolean", "default": true }
                },
                "required": ["model", "query"]
            }
        }),
        json!({
            "name": "dax_format",
            "description": "Format a DAX query or measure expression offline in pure Rust (never transmits client schema/column names to external servers).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "dax_local_desktop",
            "description": "Discover running local Power BI Desktop Analysis Services (msmdsrv.exe) instances and TCP ports.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        }),
        json!({
            "name": "dax_import_vpax",
            "description": "Open and analyze an existing .vpax VertiPaq archive file offline (supports Streamline Studio, DAX Studio, and Bravo .vpax archives).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to the .vpax archive file" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "dax_diff_vpax",
            "description": "Compare two .vpax VertiPaq archives (Before vs. After) to quantify table/column/cardinality/encoding/measure/diagnostic optimization deltas.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "before_path": { "type": "string", "description": "Baseline .vpax path" },
                    "after_path": { "type": "string", "description": "Optimized .vpax path" },
                    "html_out": { "type": "string", "description": "Optional .html report destination (requires --allow-write)" }
                },
                "required": ["before_path", "after_path"]
            }
        }),
        json!({
            "name": "dax_bpa",
            "description": "Run Tabular-Editor-style Best Practice Analyzer (36 rules across Performance, DAX, Formatting, Maintenance, Error Prevention) on a live model, offline .vpax, or offline PBIP/TMDL folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "vpax_path": { "type": "string", "description": "Offline .vpax file path" },
                    "tmdl_path": { "type": "string", "description": "Offline PBIP / .SemanticModel / TMDL folder path" },
                    "min_severity": { "type": "string", "description": "info | warning | error" }
                }
            }
        }),
        json!({
            "name": "dax_measure_lineage",
            "description": "Compute upstream dependencies and downstream blast-radius impact graph for a DAX measure (or full model) with Mermaid flowchart export, on a live model or offline PBIP/TMDL folder.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "tmdl_path": { "type": "string" },
                    "measure": { "type": "string", "description": "Optional focus measure name" }
                }
            }
        }),
        json!({
            "name": "dax_e2e_lineage",
            "description": "Trace full End-to-End Cross-Stack Data Lineage across Tier 1 & Tier 2 SQL Warehouse/Lakehouse tables & views -> Power Query M / DirectLake partitions -> Semantic Model tables -> DAX measures -> PBIP Power BI Report visuals & pages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Power BI connection name or ID (omit when using tmdl_path or pbi_sources)" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string", "description": "Semantic model name, or '__ALL__' to scan every model in the workspace" },
                    "pbi_sources": {
                        "type": "array",
                        "description": "Optional list of multiple Power BI workspaces to trace simultaneously; omit database or pass '__ALL__' to trace all models in each workspace",
                        "items": {
                            "type": "object",
                            "properties": {
                                "connection": { "type": "string" },
                                "database": { "type": "string" }
                            },
                            "required": ["connection"]
                        }
                    },
                    "tmdl_path": { "type": "string", "description": "Local PBIP folder, .pbip file, or .SemanticModel TMDL folder (auto-discovers sibling .Report)" },
                    "report_path": { "type": "string", "description": "Optional explicit Power BI .Report directory" },
                    "sql_connection": { "type": "string", "description": "Optional single SQL connection (Fabric, Databricks, Snowflake, SQL Server, Athena, Postgres, BigQuery, DuckDB, etc.) to expand upstream SQL views & base tables" },
                    "sql_database": { "type": "string" },
                    "sql_sources": {
                        "type": "array",
                        "description": "Optional list of multiple upstream SQL connections/databases across workspaces (e.g. Bronze + Silver + Gold Lakehouses)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "connection": { "type": "string" },
                                "database": { "type": "string" }
                            },
                            "required": ["connection"]
                        }
                    },
                    "sql_max_objects": { "type": "integer", "minimum": 0, "default": 60, "description": "SQL objects per source, 0 for all" },
                    "focus": { "type": "string", "description": "Optional focus node (SQL table/view, model table, measure, or report visual/page) for full blast radius" },
                    "include_live_reports": { "type": "boolean", "default": false, "description": "Discover live Power BI / Fabric Service reports bound to traced models" },
                    "include_upstream_code": { "type": "boolean", "default": false, "description": "Discover upstream Copy Jobs, Notebooks, Pipelines, Stored Procs, Tasks, MatViews & Source Systems across all 13 Tier 1 & Tier 2 engines" },
                    "force_refresh_cache": { "type": "boolean", "default": false },
                    "auto_attach_sql": { "type": "boolean", "default": false, "description": "Automatically resolve & attach saved SQL connections referenced by Semantic Model partitions" },
                    "repo_path": { "type": "string", "description": "Optional local Git repo folder (.ipynb, .py PySpark/DLT, .sql dbt/scripts) to stitch upstream code" },
                    "html_out": { "type": "string", "description": "Optional output .html path to write Shareable Offline Interactive HTML Lineage Pack (requires --allow-write)" }
                }
            }
        }),
        json!({
            "name": "dax_edit_measure",
            "description": "Cross-platform DAX Measure Authoring Lite (TMDL or Live XMLA TMSL). Dry-run returns unified diff + 36-rule BPA pre-check; set apply=true (requires --allow-write) to save atomically or deploy via TMSL createOrReplace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "tmdl_path": { "type": "string" },
                    "table": { "type": "string" },
                    "measure": { "type": "string" },
                    "new_name": { "type": "string" },
                    "expression": { "type": "string" },
                    "description": { "type": "string", "description": "Optional description; omit to preserve existing value, pass empty string to clear" },
                    "format_string": { "type": "string", "description": "Optional formatString; omit to preserve existing value, pass empty string to clear" },
                    "display_folder": { "type": "string", "description": "Optional displayFolder; omit to preserve existing value, pass empty string to clear" },
                    "is_hidden": { "type": "boolean" },
                    "expected_revision": { "type": "string", "description": "Required when apply=true: base_revision returned by the dry-run preview" },
                    "apply": { "type": "boolean", "default": false }
                },
                "required": ["table", "measure", "expression"]
            }
        }),
        json!({
            "name": "dax_snapshot",
            "description": "Capture, list, or diff lightweight Model Memory & Schema Drift Snapshots (action: save | list | diff). Saving a snapshot writes to disk and requires `streamline mcp --allow-write`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["save", "list", "diff"], "default": "list" },
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "tmdl_path": { "type": "string" },
                    "before_id": { "type": "string" },
                    "after_id": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "ci_gate",
            "description": "Run Streamline Studio's PR Impact & Quality Gate (36-rule BPA + E2E lineage blast radius + Unused Measures audit + optional .vpax diff + PR Markdown summary).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tmdl_path": { "type": "string" },
                    "report_path": { "type": "string" },
                    "repo_path": { "type": "string" },
                    "before_vpax": { "type": "string" },
                    "after_vpax": { "type": "string" },
                    "focus": { "type": "string" },
                    "max_bpa_errors": { "type": "integer", "default": 0 },
                    "max_bpa_warnings": { "type": "integer", "default": 25 },
                    "min_health_score": { "type": "integer", "default": 70 },
                    "max_size_growth_pct": { "type": "number", "default": 25.0 },
                    "fail_on_unused_measures": { "type": "boolean", "default": false }
                },
                "required": ["tmdl_path"]
            }
        }),
        json!({
            "name": "dax_refresh_history",
            "description": "Fetch Power BI / Fabric Semantic Model refresh history (last N refreshes with status, duration, and error details).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "top": { "type": "integer", "default": 20 }
                },
                "required": ["model"]
            }
        }),
        json!({
            "name": "dax_audit_report",
            "description": "Generate a unified Executive HTML Client Health Report combining VertiPaq memory charts, Best Practice Analyzer findings, and optional .vpax diff. Returns HTML or writes to html_out (requires --allow-write for disk write).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "vpax_path": { "type": "string" },
                    "tmdl_path": { "type": "string" },
                    "baseline_vpax_path": { "type": "string" },
                    "title": { "type": "string" },
                    "html_out": { "type": "string" }
                }
            }
        }),
    ];

    if allow_write {
        tools.push(json!({
            "name": "dax_load_test",
            "description": "Run a bounded concurrent multi-user DAX load test (1..=32 virtual users) to expose Fabric CU throttling and p95/p99 latency (requires --allow-write).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "queries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name": { "type": "string" },
                                "query": { "type": "string" }
                            },
                            "required": ["name", "query"]
                        }
                    },
                    "virtual_users": { "type": "integer", "default": 4 },
                    "iterations_per_user": { "type": "integer", "default": 3 },
                    "max_duration_secs": { "type": "integer", "default": 60 },
                    "ramp_up_ms": { "type": "integer", "default": 0 }
                },
                "required": ["model", "queries"]
            }
        }));
        tools.push(json!({
            "name": "dax_all_queries",
            "description": "Capture live DAX/MDX queries on a Power BI / Fabric Semantic Model for a bounded window (3..=30 seconds; creates a temporary XMLA trace and requires --allow-write).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "duration_secs": { "type": "integer", "default": 10 },
                    "max_events": { "type": "integer", "default": 50 }
                },
                "required": ["model"]
            }
        }));
        tools.push(json!({
            "name": "dax_refresh",
            "description": "Trigger a TMSL or Power BI REST refresh of a Semantic Model or specific tables (requires --allow-write).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "refresh_type": { "type": "string", "default": "automatic", "description": "Use standard for a regular Power BI on-demand refresh of the whole model. Automatic may skip ready partitions." },
                    "tables": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["model"]
            }
        }));
    }

    tools
}

pub async fn try_handle_dax_mcp_tool(
    name: &str,
    args: &Value,
    allow_write: bool,
    find_conn: fn(&str) -> Result<ConnectionProfile, String>,
) -> Option<Result<String, String>> {
    let opt_str = |k: &str| args.get(k).and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());

    match name {
        "dax_list_models" => Some(async {
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                None,
                None,
                None,
                find_conn,
            )?;
            let models = powerbi::list_semantic_models(&p).await?;
            serde_json::to_string_pretty(&models).map_err(|e| e.to_string())
        }
        .await),
        "dax_schema" => Some(async {
            if let Some(tmdl_path) = opt_str("tmdl_path").map(String::from) {
                let (schema, _) = tokio::task::spawn_blocking(move || powerbi::load_tmdl(&tmdl_path))
                    .await
                    .map_err(|e| format!("TMDL load task failed: {}", e))??;
                return serde_json::to_string_pretty(&schema).map_err(|e| e.to_string());
            }
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let schema = powerbi::load_schema(&p, &p.database).await?;
            serde_json::to_string_pretty(&schema).map_err(|e| e.to_string())
        }
        .await),
        "dax_query" => Some(async {
            let raw_query = opt_str("query").ok_or("Missing required 'query' parameter.")?;
            let bound_query = if let Some(p_val) = args.get("parameters") {
                let params: Vec<DaxParameterValue> = serde_json::from_value(p_val.clone())
                    .map_err(|e| format!("Invalid parameters array: {}", e))?;
                powerbi::bind_dax_parameters(raw_query, &params)?
            } else {
                raw_query.to_string()
            };
            let query = bound_query.as_str();
            if !allow_write {
                streamline_dax::safety::validate_read_only_dax(query)?;
            }
            let local_port = match args.get("local_port").and_then(|v| v.as_u64()) {
                Some(n) => {
                    let port = u16::try_from(n)
                        .ok()
                        .filter(|&p| p > 0)
                        .ok_or_else(|| format!("Invalid local_port '{}' (must be 1..=65535).", n))?;
                    let discovered = powerbi::discover_local_desktop();
                    if !discovered.iter().any(|inst| inst.port == port) {
                        return Err(format!(
                            "Refused local_port {}: port does not match any discovered local Power BI Desktop msmdsrv.exe instance.",
                            port
                        ));
                    }
                    Some(port)
                }
                None => None,
            };
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                opt_str("dataset_id"),
                local_port,
                find_conn,
            )?;
            let max_rows = args.get("max_rows").and_then(|v| v.as_u64()).unwrap_or(500).min(10_000) as usize;
            let timings = args.get("server_timings").and_then(|v| v.as_bool()).unwrap_or(false);
            let plan = args.get("query_plan").and_then(|v| v.as_bool()).unwrap_or(false);
            let res = powerbi::execute_query(&p, Some(&p.database), query, max_rows, timings, plan).await?;
            serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
        }
        .await),
        "dax_vertipaq" => Some(async {
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let opts = VertiPaqOptions {
                read_stats_from_data: args.get("with_data_stats").and_then(|v| v.as_bool()).unwrap_or(false),
                stats_column_batch_size: 25,
                sample_referential_integrity_violations: 5,
            };
            let vpax_path = match opt_str("export_vpax_path") {
                Some(raw) => {
                    if !allow_write {
                        return Err("export_vpax_path writes to disk and requires `streamline mcp --allow-write`.".to_string());
                    }
                    let pb = PathBuf::from(raw);
                    streamline_dax::safety::validate_vpax_output_path(&pb)?;
                    Some(pb)
                }
                None => None,
            };
            let rep = powerbi::analyze_vertipaq(&p, Some(&p.database), &opts, vpax_path.as_deref()).await?;
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_benchmark" => Some(async {
            let query = opt_str("query").ok_or("Missing required 'query' parameter.")?;
            let qname = opt_str("query_name").unwrap_or("Query");
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let requested_cold = args.get("cold_runs").and_then(|v| v.as_u64()).unwrap_or(if allow_write { 2 } else { 0 }).min(20) as usize;
            if requested_cold > 0 && !allow_write {
                return Err("Cold benchmark runs issue XMLA <ClearCache> (evicting shared model cache). Pass cold_runs=0 in read-only MCP mode or start `streamline mcp --allow-write`.".to_string());
            }
            let cfg = BenchmarkConfig {
                cold_runs: requested_cold,
                warm_runs: args.get("warm_runs").and_then(|v| v.as_u64()).unwrap_or(3).min(20) as usize,
                collect_server_timings: args.get("collect_server_timings").and_then(|v| v.as_bool()).unwrap_or(true),
                max_rows: 10_000,
            };
            let rep = powerbi::benchmark_query(&p, Some(&p.database), qname, query, &cfg).await?;
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_format" => Some(async {
            let query = opt_str("query").ok_or("Missing required 'query' parameter.")?;
            Ok(powerbi::format_dax(query))
        }
        .await),
        "dax_local_desktop" => Some(async {
            serde_json::to_string_pretty(&powerbi::discover_local_desktop()).map_err(|e| e.to_string())
        }
        .await),
        "dax_import_vpax" => Some(async {
            let path = opt_str("path")
                .ok_or("Missing required 'path' parameter.")?
                .to_string();
            let rep = tokio::task::spawn_blocking(move || powerbi::import_vpax(&path))
                .await
                .map_err(|e| format!("VPAX reader task failed: {}", e))??;
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_diff_vpax" => Some(async {
            let before = opt_str("before_path")
                .ok_or("Missing required 'before_path' parameter.")?
                .to_string();
            let after = opt_str("after_path")
                .ok_or("Missing required 'after_path' parameter.")?
                .to_string();
            let html_out = opt_str("html_out").map(String::from);
            if html_out.is_some() && !allow_write {
                return Err("html_out writes to disk and requires `streamline mcp --allow-write`.".to_string());
            }
            let diff = tokio::task::spawn_blocking(move || powerbi::diff_vpax_files(&before, &after))
                .await
                .map_err(|e| format!("VPAX diff task failed: {}", e))??;
            if let Some(out_path) = html_out {
                let input = AuditHtmlReportInput {
                    title: format!("VPAX Optimization Diff — {}", diff.summary.after_model),
                    model_name: diff.summary.after_model.clone(),
                    generated_at_utc: powerbi::now_utc_rfc3339(),
                    vertipaq: None,
                    bpa: None,
                    vpax_diff: Some(diff.clone()),
                };
                powerbi::write_audit_html_report(&input, &out_path)?;
            }
            serde_json::to_string_pretty(&diff).map_err(|e| e.to_string())
        }
        .await),
        "dax_bpa" => Some(async {
            let min_sev = opt_str("min_severity").map(String::from);
            if let Some(ref ms) = min_sev {
                streamline_dax::bpa::validate_severity(ms)?;
            }
            let rep = if let Some(tmdl_p) = opt_str("tmdl_path").map(String::from) {
                tokio::task::spawn_blocking(move || powerbi::run_bpa_tmdl(&tmdl_p, min_sev.as_deref()))
                    .await
                    .map_err(|e| format!("BPA TMDL task failed: {}", e))??
            } else if let Some(vpax_p) = opt_str("vpax_path").map(String::from) {
                tokio::task::spawn_blocking(move || powerbi::run_bpa_vpax(&vpax_p, min_sev.as_deref()))
                    .await
                    .map_err(|e| format!("BPA VPAX task failed: {}", e))??
            } else {
                let p = build_ephemeral_profile(
                    opt_str("connection"),
                    opt_str("workspace"),
                    opt_str("model"),
                    None,
                    None,
                    find_conn,
                )?;
                powerbi::run_bpa_live(&p, Some(&p.database), min_sev.as_deref()).await?
            };
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_measure_lineage" => Some(async {
            let focus = opt_str("measure").map(String::from);
            let graph = if let Some(tmdl_p) = opt_str("tmdl_path").map(String::from) {
                tokio::task::spawn_blocking(move || powerbi::measure_lineage_tmdl(&tmdl_p, focus.as_deref()))
                    .await
                    .map_err(|e| format!("TMDL lineage task failed: {}", e))??
            } else {
                let p = build_ephemeral_profile(
                    opt_str("connection"),
                    opt_str("workspace"),
                    opt_str("model"),
                    None,
                    None,
                    find_conn,
                )?;
                powerbi::measure_lineage_live(&p, Some(&p.database), focus.as_deref()).await?
            };
            serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())
        }
        .await),
        "dax_refresh_history" => Some(async {
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let top = args.get("top").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 50) as usize;
            let items = powerbi::get_refresh_history(&p, Some(&p.database), top).await?;
            serde_json::to_string_pretty(&items).map_err(|e| e.to_string())
        }
        .await),
        "dax_audit_report" => Some(async {
            let html_out = opt_str("html_out").map(String::from);
            if html_out.is_some() && !allow_write {
                return Err("Writing html_out to disk requires `streamline mcp --allow-write`.".to_string());
            }
            let (vp_opt, bpa_rep, model_name) = if let Some(tmdl_p) = opt_str("tmdl_path").map(String::from) {
                let (schema, vp) = tokio::task::spawn_blocking(move || powerbi::load_tmdl(&tmdl_p))
                    .await
                    .map_err(|e| format!("TMDL load failed: {}", e))??;
                let bpa = streamline_dax::DaxEngine::run_bpa(Some(&schema), Some(&vp), "tmdl", None);
                let mn = schema.database_name.clone();
                (Some(vp), bpa, mn)
            } else if let Some(vpax_p) = opt_str("vpax_path").map(String::from) {
                let vp = tokio::task::spawn_blocking(move || powerbi::import_vpax(&vpax_p))
                    .await
                    .map_err(|e| format!("VPAX load failed: {}", e))??;
                let bpa = streamline_dax::DaxEngine::run_bpa(None, Some(&vp), "vpax", None);
                let mn = vp.summary.model_name.clone();
                (Some(vp), bpa, mn)
            } else {
                let p = build_ephemeral_profile(
                    opt_str("connection"),
                    opt_str("workspace"),
                    opt_str("model"),
                    None,
                    None,
                    find_conn,
                )?;
                let schema = powerbi::load_schema(&p, &p.database).await?;
                let vp = powerbi::analyze_vertipaq(&p, Some(&p.database), &VertiPaqOptions::default(), None)
                    .await
                    .ok();
                let bpa = streamline_dax::DaxEngine::run_bpa(Some(&schema), vp.as_ref(), "live", None);
                let mn = schema.database_name.clone();
                (vp, bpa, mn)
            };
            let vpax_diff = if let (Some(base_p), Some(cur_vp)) = (opt_str("baseline_vpax_path").map(String::from), vp_opt.as_ref()) {
                let base_vp = tokio::task::spawn_blocking(move || powerbi::import_vpax(&base_p))
                    .await
                    .map_err(|e| format!("Baseline VPAX failed: {}", e))??;
                Some(powerbi::diff_vpax_reports(&base_vp, cur_vp))
            } else {
                None
            };
            let input = AuditHtmlReportInput {
                title: opt_str("title")
                    .map(String::from)
                    .unwrap_or_else(|| format!("Semantic Model Health Report — {}", model_name)),
                model_name,
                generated_at_utc: powerbi::now_utc_rfc3339(),
                vertipaq: vp_opt,
                bpa: Some(bpa_rep),
                vpax_diff,
            };
            if let Some(out_path) = html_out {
                let bytes = powerbi::write_audit_html_report(&input, &out_path)?;
                Ok(format!("Wrote HTML audit report ({} bytes) to {}", bytes, out_path))
            } else {
                Ok(powerbi::generate_audit_html_report(&input))
            }
        }
        .await),
        "dax_load_test" => Some(async {
            if !allow_write {
                return Err("dax_load_test consumes Fabric Capacity Units (CUs) and requires `streamline mcp --allow-write`.".to_string());
            }
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let queries: Vec<QueryGroupItem> = serde_json::from_value(
                args.get("queries").cloned().unwrap_or(Value::Array(vec![])),
            )
            .map_err(|e| format!("Invalid queries array: {}", e))?;
            let cfg = LoadTestConfig {
                virtual_users: args.get("virtual_users").and_then(|v| v.as_u64()).unwrap_or(4) as usize,
                iterations_per_user: args.get("iterations_per_user").and_then(|v| v.as_u64()).unwrap_or(3) as usize,
                max_duration_secs: args.get("max_duration_secs").and_then(|v| v.as_u64()).unwrap_or(60),
                ramp_up_ms: args.get("ramp_up_ms").and_then(|v| v.as_u64()).unwrap_or(0),
                clear_cache_before: false,
                max_rows: 500,
                queries,
            };
            let cancel = Arc::new(AtomicBool::new(false));
            let rep = powerbi::run_load_test(&p, Some(&p.database), &cfg, cancel).await?;
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_all_queries" => Some(async {
            if !allow_write {
                return Err("dax_all_queries creates a temporary server-side XMLA trace and captures live session queries; start `streamline mcp --allow-write` to enable.".to_string());
            }
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let dur = args
                .get("duration_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(10)
                .clamp(3, 30);
            let max_ev = args
                .get("max_events")
                .and_then(|v| v.as_u64())
                .unwrap_or(50)
                .clamp(1, 500) as usize;
            let cancel = Arc::new(AtomicBool::new(false));
            // Always scope MCP captures to the requested Semantic Model (prevent cross-model eavesdropping)
            let evs = powerbi::capture_all_queries(
                &p,
                Some(&p.database),
                dur,
                max_ev,
                true,
                false,
                cancel,
            )
            .await?;
            serde_json::to_string_pretty(&evs).map_err(|e| e.to_string())
        }
        .await),
        "dax_refresh" => Some(async {
            if !allow_write {
                return Err("dax_refresh is disabled in read-only mode. Start `streamline mcp --allow-write`.".to_string());
            }
            let p = build_ephemeral_profile(
                opt_str("connection"),
                opt_str("workspace"),
                opt_str("model"),
                None,
                None,
                find_conn,
            )?;
            let rtype = opt_str("refresh_type").unwrap_or("automatic");
            let tables: Vec<String> = args
                .get("tables")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default();
            powerbi::refresh_model(&p, Some(&p.database), rtype, &tables).await
        }
        .await),
        "dax_e2e_lineage" => Some(async {
            let tmdl_p = opt_str("tmdl_path");
            let rep_p = opt_str("report_path");
            let mut resolved_pbi_sources: Vec<streamline_core::models::SqlLineageSource> = Vec::new();
            if tmdl_p.is_none() {
                if let Some(arr) = args.get("pbi_sources").and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(cname) = item.get("connection").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                            let pp = find_conn(cname)?;
                            if pp.engine != EngineKind::PowerBi {
                                return Err(format!(
                                    "Power BI source '{}' uses engine '{}', not 'power_bi'.",
                                    pp.name,
                                    pp.engine.as_str()
                                ));
                            }
                            let db = item
                                .get("database")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                                .map(String::from)
                                .unwrap_or_else(|| "__ALL__".to_string());
                            resolved_pbi_sources.push(streamline_core::models::SqlLineageSource {
                                profile: pp,
                                database: db,
                            });
                        }
                    }
                }
                if resolved_pbi_sources.is_empty()
                    && (opt_str("connection").is_some() || opt_str("workspace").is_some())
                {
                    let pp = build_ephemeral_profile(
                        opt_str("connection"),
                        opt_str("workspace"),
                        opt_str("model"),
                        None,
                        None,
                        find_conn,
                    )?;
                    let db = opt_str("model")
                        .map(String::from)
                        .unwrap_or_else(|| pp.database.clone());
                    resolved_pbi_sources.push(streamline_core::models::SqlLineageSource {
                        profile: pp,
                        database: db,
                    });
                }
            }
            let mut resolved_sql_sources: Vec<streamline_core::models::SqlLineageSource> = Vec::new();
            if let Some(sc) = opt_str("sql_connection") {
                let sp = find_conn(sc)?;
                let db = opt_str("sql_database")
                    .map(String::from)
                    .unwrap_or_else(|| sp.database.clone());
                resolved_sql_sources.push(streamline_core::models::SqlLineageSource {
                    profile: sp,
                    database: db,
                });
            }
            if let Some(arr) = args.get("sql_sources").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(cname) = item.get("connection").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                        let sp = find_conn(cname)?;
                        let db = item
                            .get("database")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                            .unwrap_or_else(|| sp.database.clone());
                        resolved_sql_sources.push(streamline_core::models::SqlLineageSource {
                            profile: sp,
                            database: db,
                        });
                    }
                }
            }
            let sql_max = args
                .get("sql_max_objects")
                .and_then(|v| v.as_u64())
                .unwrap_or(60) as usize;
            let opts = streamline_core::models::E2eTraceOptions {
                include_live_reports: args.get("include_live_reports").and_then(|v| v.as_bool()).unwrap_or(false),
                include_upstream_code: args.get("include_upstream_code").and_then(|v| v.as_bool()).unwrap_or(false),
                force_refresh_cache: args.get("force_refresh_cache").and_then(|v| v.as_bool()).unwrap_or(false),
                repo_path: opt_str("repo_path").map(String::from),
                auto_attach_sql: args.get("auto_attach_sql").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let graph = powerbi::build_e2e_lineage_with_options(
                &resolved_pbi_sources,
                tmdl_p,
                rep_p,
                &resolved_sql_sources,
                sql_max,
                opt_str("focus"),
                &opts,
            )
            .await?;
            if let Some(html_out) = opt_str("html_out") {
                if !allow_write {
                    return Err("Writing HTML lineage pack to disk requires `streamline mcp --allow-write`.".to_string());
                }
                powerbi::write_e2e_lineage_html_pack(&graph, html_out)?;
            }
            serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())
        }
        .await),
        "dax_edit_measure" => Some(async {
            let apply = args.get("apply").and_then(|v| v.as_bool()).unwrap_or(false);
            if apply && !allow_write {
                return Err("Applying measure edits (TMDL write or Live XMLA TMSL deploy) requires `streamline mcp --allow-write`.".to_string());
            }
            let tmdl_p = opt_str("tmdl_path");
            let pbi_profile = if tmdl_p.is_none() {
                Some(build_ephemeral_profile(
                    opt_str("connection"),
                    opt_str("workspace"),
                    opt_str("model"),
                    None,
                    None,
                    find_conn,
                )?)
            } else {
                None
            };
            let spec = streamline_dax::models::MeasureEditSpec {
                table_name: args.get("table").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                measure_name: args.get("measure").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                new_name: opt_str("new_name").map(String::from),
                expression: args.get("expression").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                description: args.get("description").and_then(|v| v.as_str()).map(String::from),
                format_string: args.get("format_string").and_then(|v| v.as_str()).map(String::from),
                display_folder: args.get("display_folder").and_then(|v| v.as_str()).map(String::from),
                is_hidden: args.get("is_hidden").and_then(|v| v.as_bool()),
                expected_revision: args.get("expected_revision").and_then(|v| v.as_str()).map(String::from),
            };
            if apply {
                let res = powerbi::apply_measure_edit(pbi_profile.as_ref(), opt_str("model"), tmdl_p, &spec).await?;
                serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
            } else {
                let prev = powerbi::preview_measure_edit(pbi_profile.as_ref(), opt_str("model"), tmdl_p, &spec).await?;
                serde_json::to_string_pretty(&prev).map_err(|e| e.to_string())
            }
        }
        .await),
        "dax_snapshot" => Some(async {
            let action = opt_str("action").unwrap_or("list").to_ascii_lowercase();
            match action.as_str() {
                "save" => {
                    if !allow_write {
                        return Err(
                            "Saving drift snapshots writes to disk and requires `streamline mcp --allow-write`."
                                .to_string(),
                        );
                    }
                    let tmdl_p = opt_str("tmdl_path");
                    let pbi_profile = if tmdl_p.is_none() {
                        Some(build_ephemeral_profile(
                            opt_str("connection"),
                            opt_str("workspace"),
                            opt_str("model"),
                            None,
                            None,
                            find_conn,
                        )?)
                    } else {
                        None
                    };
                    let snap = powerbi::capture_and_save_snapshot(pbi_profile.as_ref(), opt_str("model"), tmdl_p).await?;
                    serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())
                }
                "diff" => {
                    let b_id = opt_str("before_id").ok_or_else(|| "before_id is required.".to_string())?;
                    let a_id = opt_str("after_id").ok_or_else(|| "after_id is required.".to_string())?;
                    let b = streamline_core::snapshots::load_snapshot_by_id(b_id)?;
                    let a = streamline_core::snapshots::load_snapshot_by_id(a_id)?;
                    let diff = streamline_core::snapshots::diff_snapshots(&b, &a);
                    serde_json::to_string_pretty(&diff).map_err(|e| e.to_string())
                }
                _ => {
                    let list = streamline_core::snapshots::list_snapshots(opt_str("model"))?;
                    serde_json::to_string_pretty(&list).map_err(|e| e.to_string())
                }
            }
        }
        .await),
        "ci_gate" => Some(async {
            let tmdl_p = opt_str("tmdl_path").ok_or_else(|| "tmdl_path is required.".to_string())?.to_string();
            let rep_p = opt_str("report_path").map(String::from);
            let repo_p = opt_str("repo_path").map(String::from);
            let b_vpax = opt_str("before_vpax").map(String::from);
            let a_vpax = opt_str("after_vpax").map(String::from);
            let focus = opt_str("focus").map(String::from);
            let cfg = streamline_dax::models::CiGateConfig {
                max_bpa_errors: args.get("max_bpa_errors").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
                max_bpa_warnings: args.get("max_bpa_warnings").and_then(|v| v.as_u64()).unwrap_or(25) as usize,
                min_health_score: args.get("min_health_score").and_then(|v| v.as_u64()).unwrap_or(70).min(100) as u8,
                max_size_growth_pct: args.get("max_size_growth_pct").and_then(|v| v.as_f64()).unwrap_or(25.0),
                fail_on_unused_measures: args.get("fail_on_unused_measures").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let rep = tokio::task::spawn_blocking(move || {
                streamline_dax::ci_gate::evaluate_ci_gate(
                    std::path::Path::new(&tmdl_p),
                    rep_p.as_deref().map(std::path::Path::new),
                    repo_p.as_deref().map(std::path::Path::new),
                    b_vpax.as_deref().map(std::path::Path::new),
                    a_vpax.as_deref().map(std::path::Path::new),
                    focus.as_deref(),
                    &cfg,
                )
            })
            .await
            .map_err(|e| format!("CI gate task failed: {}", e))??;
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        .await),
        _ => None,
    }
}

// ---------------- VS Code / Cursor JSON-RPC Sidecar Methods ----------------

pub async fn try_handle_dax_rpc(
    method: &str,
    params: &Value,
    hydrate_profile: fn(&Value) -> Result<ConnectionProfile, String>,
) -> Option<Result<Value, String>> {
    let require_pbi = |params: &Value| -> Result<ConnectionProfile, String> {
        let p = hydrate_profile(params)?;
        if p.engine != EngineKind::PowerBi {
            return Err(format!(
                "RPC method '{}' requires a 'power_bi' connection (got '{}').",
                method,
                p.engine.as_str()
            ));
        }
        Ok(p)
    };
    match method {
        "dax_vertipaq" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let with_data_stats = params
                .get("withDataStats")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let export_path = params
                .get("exportVpaxPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
            if let Some(ref ep) = export_path {
                streamline_dax::safety::validate_vpax_output_path(ep)?;
            }
            let opts = VertiPaqOptions {
                read_stats_from_data: with_data_stats,
                stats_column_batch_size: 25,
                sample_referential_integrity_violations: 5,
            };
            let rep = powerbi::analyze_vertipaq(&p, db, &opts, export_path.as_deref()).await?;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_benchmark" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let dax = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
            if params
                .get("readOnly")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                streamline_dax::safety::validate_read_only_dax(dax)?;
            }
            let qname = params.get("queryName").and_then(|v| v.as_str()).unwrap_or("Query");
            let cfg = BenchmarkConfig {
                cold_runs: params.get("coldRuns").and_then(|v| v.as_u64()).unwrap_or(2).min(20) as usize,
                warm_runs: params.get("warmRuns").and_then(|v| v.as_u64()).unwrap_or(3).min(20) as usize,
                collect_server_timings: params
                    .get("collectServerTimings")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                max_rows: 10_000,
            };
            let rep = powerbi::benchmark_query(&p, db, qname, dax, &cfg).await?;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_schema" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str()).unwrap_or("");
            let schema = powerbi::load_schema(&p, db).await?;
            serde_json::to_value(schema).map_err(|e| e.to_string())
        }
        .await),
        "dax_format" => Some(async {
            let dax = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
            Ok(Value::String(powerbi::format_dax(dax)))
        }
        .await),
        "dax_discover_local" => Some(async {
            serde_json::to_value(powerbi::discover_local_desktop()).map_err(|e| e.to_string())
        }
        .await),
        "dax_import_vpax" => Some(async {
            let path = params
                .get("path")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "Missing required 'path' parameter.".to_string())?
                .to_string();
            let rep = tokio::task::spawn_blocking(move || powerbi::import_vpax(&path))
                .await
                .map_err(|e| format!("VPAX reader task failed: {}", e))??;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_all_queries_stop" => Some(async {
            let stopped = if let Ok(mut guard) = RPC_ALL_QUERIES_CANCEL.lock() {
                if let Some(c) = guard.take() {
                    c.store(true, Ordering::Release);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            Ok(Value::Bool(stopped))
        }
        .await),
        "dax_all_queries" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let dur = params
                .get("durationSecs")
                .and_then(|v| v.as_u64())
                .unwrap_or(15)
                .clamp(3, 90);
            let max_ev = params
                .get("maxEvents")
                .and_then(|v| v.as_u64())
                .unwrap_or(100)
                .clamp(1, 1000) as usize;
            let filter = params
                .get("filterToModel")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let cancel = Arc::new(AtomicBool::new(false));
            if let Ok(mut guard) = RPC_ALL_QUERIES_CANCEL.lock() {
                if let Some(prev) = guard.replace(cancel.clone()) {
                    prev.store(true, Ordering::Release);
                }
            }
            let res = powerbi::capture_all_queries(&p, db, dur, max_ev, filter, false, cancel.clone()).await;
            if let Ok(mut guard) = RPC_ALL_QUERIES_CANCEL.lock() {
                if guard.as_ref().map(|c| Arc::ptr_eq(c, &cancel)).unwrap_or(false) {
                    *guard = None;
                }
            }
            let evs = res?;
            serde_json::to_value(evs).map_err(|e| e.to_string())
        }
        .await),
        "dax_export_data" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let tables: Vec<powerbi::DaxExportTableSpec> = serde_json::from_value(
                params.get("tables").cloned().unwrap_or(Value::Array(vec![])),
            )
            .map_err(|e| format!("Invalid tables spec: {}", e))?;
            let format = params
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("csv");
            let output_dir = params.get("outputDir").and_then(|v| v.as_str());
            let max_rows = params
                .get("maxRowsPerTable")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);
            let outcomes = powerbi::export_model_tables(
                &p, db, &tables, format, output_dir, None, None, None, max_rows,
            )
            .await?;
            serde_json::to_value(outcomes).map_err(|e| e.to_string())
        }
        .await),
        "dax_refresh" => Some(async {
            let confirmed = params
                .get("confirmWrite")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !confirmed {
                return Err("dax_refresh requires explicit confirmWrite: true.".to_string());
            }
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let rtype = params
                .get("refreshType")
                .and_then(|v| v.as_str())
                .unwrap_or("automatic");
            let tables: Vec<String> = params
                .get("tables")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let receipt = powerbi::submit_refresh(&p, db, rtype, &tables).await?;
            if params.get("returnReceipt").and_then(Value::as_bool) == Some(true) {
                serde_json::to_value(receipt).map_err(|e| e.to_string())
            } else {
                Ok(Value::String(receipt.message))
            }
        }
        .await),
        "dax_diff_vpax" => Some(async {
            let before = params
                .get("beforePath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing beforePath.")?
                .to_string();
            let after = params
                .get("afterPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing afterPath.")?
                .to_string();
            let diff = tokio::task::spawn_blocking(move || powerbi::diff_vpax_files(&before, &after))
                .await
                .map_err(|e| format!("VPAX diff task failed: {}", e))??;
            serde_json::to_value(diff).map_err(|e| e.to_string())
        }
        .await),
        "dax_bpa" => Some(async {
            let min_sev = params
                .get("minSeverity")
                .and_then(|v| v.as_str())
                .map(String::from);
            if let Some(ref ms) = min_sev {
                streamline_dax::bpa::validate_severity(ms)?;
            }
            let rep = if let Some(tmdl_p) = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
            {
                tokio::task::spawn_blocking(move || powerbi::run_bpa_tmdl(&tmdl_p, min_sev.as_deref()))
                    .await
                    .map_err(|e| format!("BPA TMDL task failed: {}", e))??
            } else if let Some(vpax_p) = params
                .get("vpaxPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
            {
                tokio::task::spawn_blocking(move || powerbi::run_bpa_vpax(&vpax_p, min_sev.as_deref()))
                    .await
                    .map_err(|e| format!("BPA VPAX task failed: {}", e))??
            } else {
                let p = require_pbi(params)?;
                let db = params.get("database").and_then(|v| v.as_str());
                powerbi::run_bpa_live(&p, db, min_sev.as_deref()).await?
            };
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_load_test_stop" => Some(async {
            let stopped = if let Ok(mut guard) = RPC_LOAD_TEST_CANCEL.lock() {
                if let Some(c) = guard.take() {
                    c.store(true, Ordering::Release);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            Ok(Value::Bool(stopped))
        }
        .await),
        "dax_load_test" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let cfg: LoadTestConfig = serde_json::from_value(
                params.get("config").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid load test config: {}", e))?;
            if cfg.clear_cache_before
                && !params
                    .get("confirmWrite")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            {
                return Err("clear_cache_before evicts shared model cache and requires confirmWrite: true.".to_string());
            }
            let cancel = Arc::new(AtomicBool::new(false));
            if let Ok(mut guard) = RPC_LOAD_TEST_CANCEL.lock() {
                if let Some(prev) = guard.replace(cancel.clone()) {
                    prev.store(true, Ordering::Release);
                }
            }
            let res = powerbi::run_load_test(&p, db, &cfg, cancel.clone()).await;
            if let Ok(mut guard) = RPC_LOAD_TEST_CANCEL.lock() {
                if guard.as_ref().map(|c| Arc::ptr_eq(c, &cancel)).unwrap_or(false) {
                    *guard = None;
                }
            }
            let rep = res?;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        .await),
        "dax_extract_params" => Some(async {
            let dax = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
            serde_json::to_value(powerbi::extract_dax_parameters(dax)).map_err(|e| e.to_string())
        }
        .await),
        "dax_bind_params" => Some(async {
            let dax = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let values: Vec<DaxParameterValue> = serde_json::from_value(
                params.get("parameters").cloned().unwrap_or(Value::Array(vec![])),
            )
            .map_err(|e| format!("Invalid parameters: {}", e))?;
            Ok(Value::String(powerbi::bind_dax_parameters(dax, &values)?))
        }
        .await),
        "dax_measure_lineage" => Some(async {
            let focus = params
                .get("measure")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from);
            let graph = if let Some(tmdl_p) = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
            {
                tokio::task::spawn_blocking(move || powerbi::measure_lineage_tmdl(&tmdl_p, focus.as_deref()))
                    .await
                    .map_err(|e| format!("TMDL lineage failed: {}", e))??
            } else {
                let p = require_pbi(params)?;
                let db = params.get("database").and_then(|v| v.as_str());
                powerbi::measure_lineage_live(&p, db, focus.as_deref()).await?
            };
            serde_json::to_value(graph).map_err(|e| e.to_string())
        }
        .await),
        "dax_load_tmdl" => Some(async {
            let path = params
                .get("path")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing path.")?
                .to_string();
            let (schema, vp) = tokio::task::spawn_blocking(move || powerbi::load_tmdl(&path))
                .await
                .map_err(|e| format!("TMDL load failed: {}", e))??;
            Ok(json!({ "schema": schema, "vertipaq": vp }))
        }
        .await),
        "dax_refresh_history" => Some(async {
            let p = require_pbi(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let top = params.get("top").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 50) as usize;
            let items = powerbi::get_refresh_history(&p, db, top).await?;
            serde_json::to_value(items).map_err(|e| e.to_string())
        }
        .await),
        "dax_export_html_report" => Some(async {
            let input: AuditHtmlReportInput = serde_json::from_value(
                params.get("report").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid report payload: {}", e))?;
            let path = params
                .get("outputPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing outputPath.")?
                .to_string();
            let bytes = tokio::task::spawn_blocking(move || powerbi::write_audit_html_report(&input, &path))
                .await
                .map_err(|e| format!("HTML report write failed: {}", e))??;
            Ok(json!({ "bytes": bytes }))
        }
        .await),
        "dax_list_workspaces" => Some(async {
            let p = require_pbi(params)?;
            let workspaces = powerbi::list_workspaces(&p).await?;
            serde_json::to_value(workspaces).map_err(|e| e.to_string())
        }
        .await),
        "dax_e2e_lineage" => Some(async {
            let tmdl_p = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let rep_p = params
                .get("reportPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let mut resolved_pbi_sources: Vec<streamline_core::models::SqlLineageSource> = Vec::new();
            if tmdl_p.is_none() {
                if let Some(arr) = params.get("pbiSources").and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(pp_val) = item.get("profile").filter(|v| !v.is_null()) {
                            let pp = hydrate_profile(&json!({ "profile": pp_val }))?;
                            if pp.engine != EngineKind::PowerBi {
                                return Err(format!(
                                    "Power BI source '{}' must use the Power BI engine.",
                                    pp.name
                                ));
                            }
                            let db = item
                                .get("database")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                                .map(String::from)
                                .unwrap_or_else(|| "__ALL__".to_string());
                            resolved_pbi_sources.push(streamline_core::models::SqlLineageSource {
                                profile: pp,
                                database: db,
                            });
                        }
                    }
                }
                if resolved_pbi_sources.is_empty()
                    && params.get("profile").map(|v| !v.is_null()).unwrap_or(false)
                {
                    let pp = require_pbi(params)?;
                    let db = params
                        .get("database")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| pp.database.clone());
                    resolved_pbi_sources.push(streamline_core::models::SqlLineageSource {
                        profile: pp,
                        database: db,
                    });
                }
            }
            let mut resolved_sql_sources: Vec<streamline_core::models::SqlLineageSource> = Vec::new();
            if let Some(arr) = params.get("sqlSources").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(sp_val) = item.get("profile").filter(|v| !v.is_null()) {
                        let sp = hydrate_profile(&json!({ "profile": sp_val }))?;
                        let db = item
                            .get("database")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                            .unwrap_or_else(|| sp.database.clone());
                        resolved_sql_sources.push(streamline_core::models::SqlLineageSource {
                            profile: sp,
                            database: db,
                        });
                    }
                }
            }
            if resolved_sql_sources.is_empty() {
                if let Some(sp) = params.get("sqlProfile").filter(|v| !v.is_null()) {
                    let hydrated = hydrate_profile(&json!({ "profile": sp }))?;
                    let db = params
                        .get("sqlDatabase")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| hydrated.database.clone());
                    resolved_sql_sources.push(streamline_core::models::SqlLineageSource {
                        profile: hydrated,
                        database: db,
                    });
                }
            }
            let sql_max = params
                .get("sqlMaxObjects")
                .and_then(|v| v.as_u64())
                .unwrap_or(60) as usize;
            let focus = params
                .get("focusNode")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let opts = streamline_core::models::E2eTraceOptions {
                include_live_reports: params.get("includeLiveReports").and_then(|v| v.as_bool()).unwrap_or(false),
                include_upstream_code: params.get("includeUpstreamCode").and_then(|v| v.as_bool()).unwrap_or(false),
                force_refresh_cache: params.get("forceRefreshCache").and_then(|v| v.as_bool()).unwrap_or(false),
                repo_path: params
                    .get("repoPath")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(String::from),
                auto_attach_sql: params.get("autoAttachSql").and_then(|v| v.as_bool()).unwrap_or(false),
            };
            let tmdl_owned = tmdl_p.map(String::from);
            let rep_owned = rep_p.map(String::from);
            let focus_owned = focus.map(String::from);
            let handle = tokio::spawn(async move {
                powerbi::build_e2e_lineage_with_options(
                    &resolved_pbi_sources,
                    tmdl_owned.as_deref(),
                    rep_owned.as_deref(),
                    &resolved_sql_sources,
                    sql_max,
                    focus_owned.as_deref(),
                    &opts,
                )
                .await
            });
            let tab = params.get("tabId").and_then(Value::as_str).unwrap_or_default();
            let seq = RPC_E2E_SEQ.fetch_add(1, Ordering::Relaxed);
            RPC_E2E_JOBS.start(tab, seq, handle.abort_handle());
            let joined = handle.await;
            RPC_E2E_JOBS.finish(tab, seq);
            let graph = match joined {
                Ok(res) => res?,
                Err(e) if e.is_cancelled() => return Err("Trace cancelled.".to_string()),
                Err(e) => return Err(format!("E2E trace task failed: {}", e)),
            };
            serde_json::to_value(graph).map_err(|e| e.to_string())
        }
        .await),
        "dax_e2e_lineage_stop" => Some(async {
            let tab = params.get("tabId").and_then(Value::as_str).unwrap_or_default();
            Ok(json!({ "cancelled": RPC_E2E_JOBS.cancel(tab) }))
        }
        .await),
        "dax_export_e2e_html_pack" => Some(async {
            let graph: streamline_dax::models::E2eLineageGraph = serde_json::from_value(
                params.get("graph").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid graph payload: {}", e))?;
            let out_path = params
                .get("outputPath")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "outputPath is required.".to_string())?
                .to_string();
            let bytes = tokio::task::spawn_blocking(move || {
                powerbi::write_e2e_lineage_html_pack(&graph, &out_path)
            })
            .await
            .map_err(|e| format!("HTML export task failed: {}", e))??;
            Ok(json!({ "bytes": bytes }))
        }
        .await),
        "dax_get_measure_details" => Some(async {
            let tmdl_p = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from);
            let table_name = params.get("tableName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let measure_name = params.get("measureName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let schema = if let Some(tp) = tmdl_p {
                tokio::task::spawn_blocking(move || powerbi::load_tmdl(&tp).map(|(s, _)| s))
                    .await
                    .map_err(|e| format!("TMDL load failed: {}", e))??
            } else {
                let p = require_pbi(params)?;
                let db = params
                    .get("database")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&p.database);
                powerbi::load_schema(&p, db).await?
            };
            let m_low = measure_name.to_ascii_lowercase();
            let t_low = table_name.to_ascii_lowercase();
            let found = schema
                .measures
                .iter()
                .find(|m| {
                    m.name.eq_ignore_ascii_case(&m_low)
                        && (t_low.is_empty() || m.table_name.eq_ignore_ascii_case(&t_low))
                })
                .or_else(|| schema.measures.iter().find(|m| m.name.eq_ignore_ascii_case(&m_low)))
                .cloned();
            Ok(json!({
                "found": found,
                "measures": schema.measures,
            }))
        }
        .await),
        "dax_preview_measure_edit" | "dax_apply_measure_edit" => Some(async {
            let is_apply = method == "dax_apply_measure_edit";
            let tmdl_p = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let pbi_profile = if tmdl_p.is_none()
                && params.get("profile").map(|v| !v.is_null()).unwrap_or(false)
            {
                Some(require_pbi(params)?)
            } else {
                None
            };
            let db = params
                .get("database")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let spec: streamline_dax::models::MeasureEditSpec = serde_json::from_value(
                params.get("spec").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| format!("Invalid MeasureEditSpec: {}", e))?;
            if is_apply {
                let res = powerbi::apply_measure_edit(pbi_profile.as_ref(), db, tmdl_p, &spec).await?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            } else {
                let prev = powerbi::preview_measure_edit(pbi_profile.as_ref(), db, tmdl_p, &spec).await?;
                serde_json::to_value(prev).map_err(|e| e.to_string())
            }
        }
        .await),
        "dax_save_snapshot" => Some(async {
            let tmdl_p = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let pbi_profile = if tmdl_p.is_none()
                && params.get("profile").map(|v| !v.is_null()).unwrap_or(false)
            {
                Some(require_pbi(params)?)
            } else {
                None
            };
            let db = params.get("database").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
            let snap = powerbi::capture_and_save_snapshot(pbi_profile.as_ref(), db, tmdl_p).await?;
            serde_json::to_value(snap).map_err(|e| e.to_string())
        }
        .await),
        "dax_list_snapshots" => Some(async {
            let mf = params.get("modelFilter").and_then(|v| v.as_str());
            let list = streamline_core::snapshots::list_snapshots(mf)?;
            serde_json::to_value(list).map_err(|e| e.to_string())
        }
        .await),
        "dax_diff_snapshots" => Some(async {
            let b_id = params.get("beforeId").and_then(|v| v.as_str()).ok_or_else(|| "beforeId is required.".to_string())?;
            let a_id = params.get("afterId").and_then(|v| v.as_str()).ok_or_else(|| "afterId is required.".to_string())?;
            let b = streamline_core::snapshots::load_snapshot_by_id(b_id)?;
            let a = streamline_core::snapshots::load_snapshot_by_id(a_id)?;
            let diff = streamline_core::snapshots::diff_snapshots(&b, &a);
            serde_json::to_value(diff).map_err(|e| e.to_string())
        }
        .await),
        "dax_ci_gate" => Some(async {
            let tmdl_p = params
                .get("tmdlPath")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "tmdlPath is required.".to_string())?
                .to_string();
            let rep_p = params.get("reportPath").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from);
            let repo_p = params.get("repoPath").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from);
            let b_vpax = params.get("beforeVpax").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from);
            let a_vpax = params.get("afterVpax").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from);
            let focus = params.get("focusNode").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()).map(String::from);
            let cfg: streamline_dax::models::CiGateConfig = params
                .get("config")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let rep = tokio::task::spawn_blocking(move || {
                streamline_dax::ci_gate::evaluate_ci_gate(
                    std::path::Path::new(&tmdl_p),
                    rep_p.as_deref().map(std::path::Path::new),
                    repo_p.as_deref().map(std::path::Path::new),
                    b_vpax.as_deref().map(std::path::Path::new),
                    a_vpax.as_deref().map(std::path::Path::new),
                    focus.as_deref(),
                    &cfg,
                )
            })
            .await
            .map_err(|e| format!("CI gate task failed: {}", e))??;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        .await),
        _ => None,
    }
}
