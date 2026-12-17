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
use streamline_dax::models::{BenchmarkConfig, QueryGroupItem, VertiPaqOptions};

static RPC_ALL_QUERIES_CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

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
        #[arg(long)]
        measures_only: bool,
        #[arg(long)]
        json: bool,
    },
    /// Execute a DAX query (with optional --timings Server Timings & --plan Logical/Physical Query Plan)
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
    /// Run VertiPaq Analyzer (fast DMV-only by default; optional --export-vpax .vpax archive)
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
}

fn build_ephemeral_profile(
    conn_opt: Option<&str>,
    workspace_opt: Option<&str>,
    model_opt: Option<&str>,
    dataset_id_opt: Option<&str>,
    local_port_opt: Option<u16>,
    find_conn: fn(&str) -> Result<ConnectionProfile, String>,
) -> Result<ConnectionProfile, String> {
    if let Some(port) = local_port_opt {
        return Ok(ConnectionProfile {
            id: String::new(),
            name: format!("Local Power BI Desktop ({})", port),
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
            measures_only,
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
            let schema = powerbi::load_schema(&p, &p.database).await?;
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
            max_rows,
            timings,
            plan,
            allow_write,
            json: as_json,
        } => {
            let dax = read_dax_input(query, file)?;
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
            "description": "Retrieve complete Semantic Model metadata via $SYSTEM.TMSCHEMA_* DMVs: tables, columns, measures (with DAX expressions & format strings), relationships, partitions, and calculation groups.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string", "description": "Semantic Model name" }
                },
                "required": ["model"]
            }
        }),
        json!({
            "name": "dax_query",
            "description": "Execute a read-only DAX query (EVALUATE / DEFINE) or $SYSTEM.* DMV against Power BI / Fabric XMLA, Pro REST fallback, or local Power BI Desktop. Optionally capture Server Timings (FE/SE/DirectQuery/xmSQL/CALLBACKDATAID) and Logical/Physical Query Plans.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "workspace": { "type": "string" },
                    "model": { "type": "string" },
                    "dataset_id": { "type": "string", "description": "Optional Dataset GUID for workspaces with duplicate model names" },
                    "local_port": { "type": "integer", "description": "Optional local Power BI Desktop TCP port" },
                    "query": { "type": "string", "description": "DAX query (EVALUATE ...) or DMV" },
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
    ];

    if allow_write {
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
                    "refresh_type": { "type": "string", "default": "automatic" },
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
            let query = opt_str("query").ok_or("Missing required 'query' parameter.")?;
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
            Ok(Value::String(powerbi::refresh_model(&p, db, rtype, &tables).await?))
        }
        .await),
        _ => None,
    }
}
