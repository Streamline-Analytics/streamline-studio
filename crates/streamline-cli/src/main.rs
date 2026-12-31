//! Streamline CLI, MCP Server, and VS Code JSON-RPC sidecar binary.
//! Shares `streamline-core` across 12 SQL engines and Power BI semantic models.

mod dax_cmd;
mod fabric_targets;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use streamline_core::models::{
    ConnectionProfile, DiffRequest, QueryResultPayload, ResultSetGrid, SavedSnippet,
};
use streamline_core::{ai, dispatcher, io_transfer, power_tools, store};

#[derive(Parser)]
#[command(
    name = "streamline",
    version,
    about = "Streamline Studio CLI, MCP server and editor tools for SQL, DAX and data lineage across 13 engines"
)]
struct Cli {
    /// Use the matching, already signed-in Azure CLI account for saved Microsoft
    /// connections. No Studio Keychain access, browser sign-in or profile changes.
    #[arg(long, global = true)]
    headless_azure: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, ValueEnum)]
enum OutputFormat {
    Json,
    Csv,
    Markdown,
    Table,
}

#[derive(Clone, ValueEnum)]
enum DeployMode {
    View,
    Ddl,
}

#[derive(Subcommand)]
enum Commands {
    /// List saved Streamline Studio connections (secrets scrubbed)
    ListConnections {
        #[arg(long)]
        json: bool,
    },
    /// Test connectivity to a saved connection
    Test {
        #[arg(long)]
        conn: String,
    },
    /// List databases / datasets / schemas
    Databases {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        json: bool,
    },
    /// List tables, views, procedures, and functions
    Objects {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        db: String,
        #[arg(long)]
        json: bool,
    },
    /// Inventory a Fabric or Power BI workspace, including items without a semantic model
    FabricItems {
        #[arg(long)]
        conn: String,
        /// Lakehouse name when resolving a Fabric SQL endpoint without a workspace ID
        #[arg(long)]
        db: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List columns and primary keys for a table or view
    Columns {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        db: String,
        #[arg(long, default_value = "dbo")]
        schema: String,
        #[arg(long)]
        table: String,
        #[arg(long)]
        json: bool,
    },
    /// Retrieve SQL DDL or preview a Fabric COPY_JOB, PIPELINE or NOTEBOOK
    Ddl {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        db: String,
        #[arg(long, default_value = "dbo")]
        schema: String,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "VIEW")]
        kind: String,
        /// Fabric item ID from fabric-items for duplicate display names
        #[arg(long)]
        item_id: Option<String>,
    },
    /// Run a zero-scan Estimated Execution Plan (or Actual Plan with --actual)
    Explain {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        db: Option<String>,
        #[arg(long)]
        sql: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long)]
        actual: bool,
        #[arg(long)]
        json: bool,
    },
    /// Execute a SQL query (strictly read-only by default; pass --allow-write for DDL/DML)
    Query {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        db: Option<String>,
        #[arg(long)]
        sql: Option<String>,
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
        format: OutputFormat,
        #[arg(long, default_value_t = 1000)]
        max_rows: usize,
        #[arg(long)]
        allow_write: bool,
        #[arg(long)]
        export: Option<PathBuf>,
    },
    /// Deploy SQL view or DDL files safely (drop-in replacement for pyodbc deploy scripts)
    Deploy {
        #[arg(long)]
        conn: String,
        #[arg(long)]
        db: Option<String>,
        #[arg(long, value_enum, default_value_t = DeployMode::View)]
        mode: DeployMode,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Pure-Rust DAX Studio engine: XMLA, VertiPaq Analyzer (.vpax), Server Timings, Query Plans, Benchmarks & Local PBI Desktop
    Dax {
        #[command(subcommand)]
        action: dax_cmd::DaxCommands,
    },
    /// Headless PR Impact & Quality Gate (36-rule BPA + E2E blast radius + Unused Measures + optional .vpax diff + PR Markdown summary)
    Ci {
        /// Local PBIP project folder, .pbip file, or .SemanticModel TMDL folder
        #[arg(long)]
        tmdl: PathBuf,
        /// Optional explicit .Report folder or .pbix archive
        #[arg(long)]
        report: Option<PathBuf>,
        /// Optional local Git repo folder (.ipynb, .py PySpark/DLT, .sql dbt/scripts)
        #[arg(long)]
        repo: Option<PathBuf>,
        /// Optional baseline .vpax archive for before/after memory diff
        #[arg(long)]
        before_vpax: Option<PathBuf>,
        /// Optional target .vpax archive for before/after memory diff
        #[arg(long)]
        after_vpax: Option<PathBuf>,
        /// Optional focus node (table, view, measure, or visual) for blast-radius impact section
        #[arg(long)]
        focus: Option<String>,
        /// Maximum allowed BPA error count (default 0)
        #[arg(long, default_value_t = 0)]
        max_bpa_errors: usize,
        /// Maximum allowed BPA warning count (default 25)
        #[arg(long, default_value_t = 25)]
        max_bpa_warnings: usize,
        /// Minimum required BPA health score 0..=100 (default 70)
        #[arg(long, default_value_t = 70)]
        min_health_score: u8,
        /// Maximum allowed .vpax memory growth percentage (default 25.0)
        #[arg(long, default_value_t = 25.0)]
        max_size_growth_pct: f64,
        /// Fail the CI gate if any unused DAX measures are detected
        #[arg(long)]
        fail_on_unused_measures: bool,
        /// Optional output path to write the GitHub/Azure DevOps PR Markdown summary
        #[arg(long)]
        markdown_out: Option<PathBuf>,
        /// Optional output path to write the Offline Interactive HTML Lineage & Audit Pack
        #[arg(long)]
        html_out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Run as a Model Context Protocol (MCP) JSON-RPC stdio server for local AI agents
    Mcp {
        /// Allow non-read-only SQL statements in execute_query
        #[arg(long)]
        allow_write: bool,
        /// Expose deploy_view tool (strictly restricted to CREATE [OR ALTER|OR REPLACE] VIEW)
        #[arg(long)]
        allow_view_deploy: bool,
        /// Expose a separate execute_write tool for DDL/DML writes (keeps execute_query strictly read-only so clients can gate execute_write behind interactive approval)
        #[arg(long)]
        allow_write_tool: bool,
    },
    /// Check GitHub Releases for a newer Streamline Studio version (and optionally download & open the installer)
    Update {
        /// Download and launch the official installer for this platform if a newer version is available
        #[arg(long)]
        download: bool,
        #[arg(long)]
        json: bool,
    },
    /// Serve newline-delimited JSON-RPC 2.0 over stdin and stdout
    #[command(after_help = include_str!("rpc_help.txt"))]
    Rpc,
}

fn find_connection(conn_ref: &str) -> Result<ConnectionProfile, String> {
    let conns = store::try_load_connection_metadata()?;
    let needle = conn_ref.trim();
    if needle.is_empty() {
        return Err("Connection name or ID is required.".into());
    }
    let selected = if let Some(p) = conns.iter().find(|c| c.id.eq_ignore_ascii_case(needle)) {
        p
    } else {
        let low = needle.to_ascii_lowercase();
        let exact = conns.iter().any(|c| c.name.eq_ignore_ascii_case(needle));
        let mut matches = conns.iter().filter(|c| {
            if exact { c.name.eq_ignore_ascii_case(needle) } else { c.name.to_ascii_lowercase().contains(&low) }
        });
        let selected = matches.next().ok_or_else(|| format!("Connection '{needle}' not found."))?;
        if matches.next().is_some() {
            return Err(format!("Ambiguous connection '{needle}'. Select the saved connection by ID."));
        }
        selected
    };
    store::try_load_connection_by_id(&selected.id)
}

async fn fabric_items(
    connection: &str,
    database: Option<&str>,
) -> Result<Vec<streamline_core::fabric::WorkspaceObject>, String> {
    let profile = find_connection(connection)?;
    use streamline_core::models::EngineKind;
    if !matches!(profile.engine, EngineKind::PowerBi | EngineKind::Fabric) {
        return Err("Choose a saved Power BI or Fabric connection.".into());
    }
    let databases: Vec<_> = database.into_iter().map(str::to_owned).collect();
    dispatcher::list_fabric_workspace_items(&profile, &databases).await
}

fn read_sql_input(sql: Option<String>, file: Option<PathBuf>) -> Result<String, String> {
    match (sql, file) {
        (Some(s), _) => Ok(s),
        (None, Some(path)) => {
            std::fs::read_to_string(&path).map_err(|e| format!("Failed reading {:?}: {}", path, e))
        }
        (None, None) => Err("Provide either --sql \"...\" or --file path.sql".to_string()),
    }
}

pub fn validate_view_deploy_sql(sql: &str) -> Result<(), String> {
    let stripped = ai::strip_comments_and_strings(sql);
    // Split on T-SQL standalone GO batch separators; validate every non-empty batch
    let mut batches: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in stripped.lines() {
        if line.trim().eq_ignore_ascii_case("GO") {
            if !current.trim().is_empty() {
                batches.push(std::mem::take(&mut current));
            }
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.trim().is_empty() {
        batches.push(current);
    }

    if batches.is_empty() {
        return Err("Refusing view deploy: SQL script is empty.".to_string());
    }

    const FORBIDDEN_BODY_TOKENS: &[&str] = &[
        "DROP", "TRUNCATE", "DELETE", "INSERT", "UPDATE", "MERGE", "EXEC", "EXECUTE",
        "GRANT", "REVOKE", "KILL", "ATTACH", "DETACH", "COPY", "PUT", "CALL", "PRAGMA",
        "DO", "INTO", "ALTER", "CREATE", "VACUUM", "REINDEX",
    ];

    for batch in &batches {
        let trimmed = batch.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains(';') {
            return Err(
                "Refusing view deploy: multiple semicolon-separated statements are not allowed in view-deploy mode."
                    .to_string(),
            );
        }
        let tokens: Vec<String> = trimmed
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase())
            .collect();

        let header_len = if tokens.len() >= 2 && tokens[0] == "CREATE" && tokens[1] == "VIEW" {
            2
        } else if tokens.len() >= 4
            && tokens[0] == "CREATE"
            && tokens[1] == "OR"
            && (tokens[2] == "ALTER" || tokens[2] == "REPLACE")
            && tokens[3] == "VIEW"
        {
            4
        } else {
            return Err(
                "Refusing view deploy: statement must begin with CREATE [OR ALTER | OR REPLACE] VIEW."
                    .to_string(),
            );
        };

        for tok in &tokens[header_len..] {
            if FORBIDDEN_BODY_TOKENS.contains(&tok.as_str()) {
                return Err(format!(
                    "Refusing view deploy: forbidden keyword '{}' detected in view script.",
                    tok
                ));
            }
        }
    }
    Ok(())
}

fn format_grid_markdown(grid: &ResultSetGrid) -> String {
    if grid.columns.is_empty() {
        return "(0 columns)".to_string();
    }
    let mut out = String::new();
    out.push('|');
    for c in &grid.columns {
        out.push_str(&format!(" {} |", c.name.replace('|', "\\|")));
    }
    out.push('\n');
    out.push('|');
    for _ in &grid.columns {
        out.push_str(" --- |");
    }
    out.push('\n');
    for r in &grid.rows {
        out.push('|');
        for cell in r {
            let v = cell.as_deref().unwrap_or("NULL").replace('|', "\\|").replace('\n', " ");
            out.push_str(&format!(" {} |", v));
        }
        out.push('\n');
    }
    out
}

fn format_grid_csv(grid: &ResultSetGrid) -> String {
    let mut lines = Vec::new();
    let esc = |s: &str| {
        if s.contains(',') || s.contains('"') || s.contains('\n') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };
    lines.push(grid.columns.iter().map(|c| esc(&c.name)).collect::<Vec<_>>().join(","));
    for r in &grid.rows {
        lines.push(
            r.iter()
                .map(|c| c.as_deref().map(esc).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    lines.join("\n")
}

fn format_grid_table(grid: &ResultSetGrid) -> String {
    if grid.columns.is_empty() {
        return "(no result rows)".to_string();
    }
    let mut widths: Vec<usize> = grid.columns.iter().map(|c| c.name.chars().count().min(48)).collect();
    for r in &grid.rows {
        for (i, cell) in r.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                let len = cell.as_deref().unwrap_or("NULL").chars().count().min(48);
                if len > *w {
                    *w = len;
                }
            }
        }
    }
    let mut out = String::new();
    for (i, c) in grid.columns.iter().enumerate() {
        out.push_str(&format!("{:width$}  ", c.name, width = widths[i]));
    }
    out.push('\n');
    for w in &widths {
        out.push_str(&format!("{}  ", "-".repeat(*w)));
    }
    out.push('\n');
    for r in &grid.rows {
        for (i, cell) in r.iter().enumerate() {
            let raw = cell.as_deref().unwrap_or("NULL").replace('\n', " ");
            let trunc = if raw.chars().count() > 48 {
                format!("{}…", raw.chars().take(47).collect::<String>())
            } else {
                raw
            };
            out.push_str(&format!("{:width$}  ", trunc, width = widths[i]));
        }
        out.push('\n');
    }
    out
}

fn scrubbed_connections_json() -> Result<Value, String> {
    let conns = store::try_load_connection_metadata()?;
    let list: Vec<Value> = conns
        .into_iter()
        .map(|c| {
            json!({
                "id": c.id,
                "name": c.name,
                "engine": c.engine.as_str(),
                "auth_mode": c.auth_mode,
                "host": c.host,
                "database": c.database,
                "project_id": c.project_id,
                "file_path": c.file_path,
                "catalog": c.catalog
            })
        })
        .collect();
    Ok(Value::Array(list))
}

fn mcp_tools_schema(allow_write: bool, allow_view_deploy: bool, allow_write_tool: bool) -> Value {
    let mut tools = vec![
        json!({
            "name": "list_connections",
            "description": "List all saved Streamline Studio database connections (across Fabric, SQL Server, Athena, Snowflake, Databricks, PostgreSQL, BigQuery, DuckDB, MySQL, ClickHouse, Trino, and SQLite).",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "list_databases",
            "description": "List databases, datasets, or schemas for a saved connection.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Connection name or ID from list_connections" }
                },
                "required": ["connection"]
            }
        }),
        json!({
            "name": "list_objects",
            "description": "List tables, views, stored procedures, and functions in a database/schema.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" }
                },
                "required": ["connection", "database"]
            }
        }),
        json!({
            "name": "list_fabric_workspace_items",
            "description": "List all visible Fabric workspace items. Use lineage_id to focus dax_e2e_lineage, or item_id to preview a notebook, pipeline or Copy Job.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string", "description": "Optional Lakehouse for Fabric SQL endpoints" }
                },
                "required": ["connection"]
            }
        }),
        json!({
            "name": "list_columns",
            "description": "List columns, data types, nullability, and primary keys for a table or view.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "schema": { "type": "string", "default": "dbo" },
                    "table": { "type": "string" }
                },
                "required": ["connection", "database", "table"]
            }
        }),
        json!({
            "name": "script_object",
            "description": "Return SQL DDL or a Fabric COPY_JOB, NOTEBOOK or PIPELINE definition. Use an empty database for a workspace without models.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "schema": { "type": "string", "default": "dbo" },
                    "name": { "type": "string" },
                    "kind": { "type": "string", "default": "VIEW" },
                    "item_id": { "type": "string", "description": "Fabric item ID, required for duplicate display names" }
                },
                "required": ["connection", "database", "name"]
            }
        }),
        json!({
            "name": "explain_query",
            "description": "Run a zero-scan Estimated Execution Plan (EXPLAIN / SHOWPLAN_XML / BigQuery dryRun) to validate syntax, schema, and cost before executing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "sql": { "type": "string" },
                    "actual": { "type": "boolean", "default": false }
                },
                "required": ["connection", "sql"]
            }
        }),
        json!({
            "name": "execute_query",
            "description": if allow_write {
                "Execute a SQL query against a saved connection (writes enabled via --allow-write)."
            } else {
                "Execute a read-only SQL SELECT/WITH/SHOW/DESCRIBE query against a saved connection. Writes/DDL are blocked by safety gate."
            },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "sql": { "type": "string" },
                    "max_rows": { "type": "integer", "default": 200 }
                },
                "required": ["connection", "sql"]
            }
        }),
        json!({
            "name": "list_activity",
            "description": "Inspect currently running queries / active sessions on a connection.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" }
                },
                "required": ["connection"]
            }
        }),
        json!({
            "name": "profile_table",
            "description": "Profile a table or view (null %, distinct counts, min/max/avg, top-5 value distributions) across any of the 12 SQL engines.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "schema": { "type": "string", "default": "dbo" },
                    "table": { "type": "string" },
                    "sample_limit": { "type": "integer", "default": 5000 }
                },
                "required": ["connection", "database", "table"]
            }
        }),
        json!({
            "name": "er_lineage",
            "description": "Generate an Entity-Relationship graph & View-to-Table SQL lineage (including Mermaid erDiagram & flowchart) for a database.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "max_objects": { "type": "integer", "minimum": 0, "default": 30, "description": "SQL tables and views to include, 0 for all" },
                    "focus_object": { "type": "string", "description": "Optional schema.table or view name to trace upstream/downstream lineage and FK neighbors" },
                    "schema_filter": { "type": "string", "description": "Optional schema name to scope the diagram" }
                },
                "required": ["connection", "database"]
            }
        }),
    ];

    if allow_view_deploy || allow_write {
        tools.push(json!({
            "name": "deploy_view",
            "description": "Deploy a CREATE [OR ALTER|OR REPLACE] VIEW statement safely (refuses DROP TABLE / DELETE / TRUNCATE).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string" },
                    "database": { "type": "string" },
                    "sql": { "type": "string" }
                },
                "required": ["connection", "sql"]
            }
        }));
    }

    if allow_write_tool || allow_write {
        tools.push(json!({
            "name": "execute_write",
            "description": "Execute a write/DDL SQL statement (DROP, DELETE, ALTER, CREATE TABLE, INSERT, UPDATE, MSCK REPAIR TABLE) against a saved connection. Intended to be gated behind explicit human approval; keep read-only queries on execute_query and views on deploy_view.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "connection": { "type": "string", "description": "Saved connection name or ID" },
                    "database": { "type": "string", "description": "Optional database override" },
                    "sql": { "type": "string", "description": "Write or DDL SQL statement to execute" },
                    "reason": { "type": "string", "description": "Short human-readable reason shown in the approval prompt" }
                },
                "required": ["connection", "sql", "reason"]
            }
        }));
    }

    tools.extend(dax_cmd::dax_mcp_tools_schema(allow_write));

    Value::Array(tools)
}

async fn handle_mcp_tool(
    name: &str,
    args: &Value,
    allow_write: bool,
    allow_view_deploy: bool,
    allow_write_tool: bool,
) -> Result<String, String> {
    let get_str = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    match name {
        "list_connections" => {
            serde_json::to_string_pretty(&scrubbed_connections_json()?).map_err(|e| e.to_string())
        }
        "list_databases" => {
            let p = find_connection(&get_str("connection"))?;
            let dbs = dispatcher::list_databases(&p).await?;
            serde_json::to_string_pretty(&dbs).map_err(|e| e.to_string())
        }
        "list_objects" => {
            let p = find_connection(&get_str("connection"))?;
            let objs = dispatcher::list_objects(&p, &get_str("database")).await?;
            serde_json::to_string_pretty(&objs).map_err(|e| e.to_string())
        }
        "list_fabric_workspace_items" => {
            let items = fabric_items(&get_str("connection"), args.get("database").and_then(Value::as_str)).await?;
            serde_json::to_string_pretty(&items).map_err(|e| e.to_string())
        }
        "list_columns" => {
            let p = find_connection(&get_str("connection"))?;
            let schema = {
                let s = get_str("schema");
                if s.is_empty() { "dbo".to_string() } else { s }
            };
            let cols = dispatcher::list_columns(&p, &get_str("database"), &schema, &get_str("table")).await?;
            serde_json::to_string_pretty(&cols).map_err(|e| e.to_string())
        }
        "script_object" => {
            let p = find_connection(&get_str("connection"))?;
            let schema = {
                let s = get_str("schema");
                if s.is_empty() { "dbo".to_string() } else { s }
            };
            let kind = {
                let k = get_str("kind");
                if k.is_empty() { "VIEW".to_string() } else { k }
            };
            dispatcher::script_object_by_id(
                &p, &get_str("database"), &schema, &get_str("name"), &kind, args.get("item_id").and_then(Value::as_str),
            ).await
        }
        "explain_query" => {
            let p = find_connection(&get_str("connection"))?;
            let db = args.get("database").and_then(|v| v.as_str());
            let sql = get_str("sql");
            let actual = args.get("actual").and_then(|v| v.as_bool()).unwrap_or(false);
            if !allow_write {
                if p.engine == streamline_core::models::EngineKind::PowerBi {
                    streamline_dax::safety::validate_read_only_dax(&sql)?;
                } else if !ai::is_read_only_sql(&sql) {
                    return Err("Safety gate blocked explain_query on non-read-only SQL.".to_string());
                }
            }
            let res = dispatcher::execute_query(&p, db, &sql, 100, !actual, actual).await?;
            serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
        }
        "execute_query" => {
            let p = find_connection(&get_str("connection"))?;
            let db = args.get("database").and_then(|v| v.as_str());
            let sql = get_str("sql");
            if !allow_write {
                if p.engine == streamline_core::models::EngineKind::PowerBi {
                    streamline_dax::safety::validate_read_only_dax(&sql)?;
                } else if !ai::is_read_only_sql(&sql) {
                    return Err("Safety gate blocked non-read-only SQL. Start `streamline mcp --allow-write` or use `deploy_view` for views.".to_string());
                }
            }
            let max_rows = args
                .get("max_rows")
                .and_then(|v| v.as_u64())
                .unwrap_or(200)
                .min(5000) as usize;
            let res = dispatcher::execute_query(&p, db, &sql, max_rows, false, false).await?;
            serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
        }
        "deploy_view" => {
            if !allow_view_deploy && !allow_write {
                return Err("deploy_view is disabled. Start with `streamline mcp --allow-view-deploy`.".to_string());
            }
            let p = find_connection(&get_str("connection"))?;
            let db = args.get("database").and_then(|v| v.as_str());
            let sql = get_str("sql");
            validate_view_deploy_sql(&sql)?;
            let res = dispatcher::execute_query(&p, db, &sql, 100, false, false).await?;
            serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
        }
        "execute_write" => {
            if !allow_write_tool && !allow_write {
                return Err("execute_write is disabled. Start with `streamline mcp --allow-write-tool`.".to_string());
            }
            let p = find_connection(&get_str("connection"))?;
            if p.engine == streamline_core::models::EngineKind::PowerBi {
                return Err("execute_write does not support Power BI DAX connections.".to_string());
            }
            let db = args.get("database").and_then(|v| v.as_str());
            let sql = get_str("sql");
            if sql.trim().is_empty() {
                return Err("execute_write requires a non-empty `sql` statement.".to_string());
            }
            let reason = get_str("reason");
            if reason.trim().is_empty() {
                return Err("execute_write requires a non-empty `reason` for the approval prompt.".to_string());
            }
            let res = dispatcher::execute_query(&p, db, &sql, 100, false, false).await?;
            serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
        }
        "list_activity" => {
            let p = find_connection(&get_str("connection"))?;
            let db = args.get("database").and_then(|v| v.as_str());
            let items = dispatcher::list_activity(&p, db).await?;
            serde_json::to_string_pretty(&items).map_err(|e| e.to_string())
        }
        "profile_table" => {
            let p = find_connection(&get_str("connection"))?;
            let schema = {
                let s = get_str("schema");
                if s.is_empty() { "dbo".to_string() } else { s }
            };
            let lim = args.get("sample_limit").and_then(|v| v.as_u64()).unwrap_or(5000) as usize;
            let rep = power_tools::profile_table(&p, &get_str("database"), &schema, &get_str("table"), lim).await?;
            serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())
        }
        "er_lineage" => {
            let p = find_connection(&get_str("connection"))?;
            let max_objs = args.get("max_objects").and_then(|v| v.as_u64()).unwrap_or(30) as usize;
            let focus = args.get("focus_object").and_then(|v| v.as_str());
            let schema = args.get("schema_filter").and_then(|v| v.as_str());
            let g = power_tools::build_er_lineage_scoped(&p, &get_str("database"), max_objs, focus, schema).await?;
            serde_json::to_string_pretty(&g).map_err(|e| e.to_string())
        }
        other => {
            if let Some(res) =
                dax_cmd::try_handle_dax_mcp_tool(other, args, allow_write, find_connection).await
            {
                res
            } else {
                Err(format!("Unknown MCP tool '{}'", other))
            }
        }
    }
}

async fn run_mcp_server(
    allow_write: bool,
    allow_view_deploy: bool,
    allow_write_tool: bool,
) -> Result<(), String> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                });
                let _ = writeln!(stdout, "{}", err_resp);
                let _ = stdout.flush();
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));

        // Notifications have no id and expect no response
        if id.is_none() {
            continue;
        }
        let id = id.unwrap();

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "streamline-studio",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": mcp_tools_schema(allow_write, allow_view_deploy, allow_write_tool) }
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let tool_args = params.get("arguments").cloned().unwrap_or(json!({}));
                match handle_mcp_tool(tool_name, &tool_args, allow_write, allow_view_deploy, allow_write_tool).await {
                    Ok(text) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": false
                        }
                    }),
                    Err(err_msg) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": err_msg }],
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {}", method) }
            }),
        };

        let _ = writeln!(stdout, "{}", resp);
        let _ = stdout.flush();
    }
    Ok(())
}

/// Resolve an authoritative saved ConnectionProfile by ID for runtime RPC calls.
/// Never copies Keychain secrets onto a caller-altered host/port/endpoint.
fn resolve_authoritative_profile(p: ConnectionProfile) -> Result<ConnectionProfile, String> {
    if p.id.trim().is_empty() {
        if streamline_core::headless_azure::enabled() {
            return Err("Headless Azure RPC requires a saved connection.".into());
        }
        // Unsaved profile (e.g. test_connection before saving): no stored Keychain secrets are attached.
        return Ok(p);
    }
    if p.id.contains(":model:") {
        return fabric_targets::resolve(&p.id);
    }
    store::try_load_connection_by_id(&p.id)
}

fn parse_rpc_profile(params: &Value) -> Result<ConnectionProfile, String> {
    const HINT: &str = "params.profile requires a ConnectionProfile with id, name, engine and auth_mode. \
                        Use an object from get_connections or see streamline rpc --help.";
    let profile = params
        .get("profile")
        .ok_or_else(|| format!("missing profile. {HINT}"))?;
    serde_json::from_value(profile.clone()).map_err(|e| format!("{e}. {HINT}"))
}

fn hydrate_rpc_profile(params: &Value) -> Result<ConnectionProfile, String> {
    resolve_authoritative_profile(parse_rpc_profile(params)?)
}

async fn handle_rpc_method(method: &str, params: &Value) -> Result<Value, String> {
    if streamline_core::headless_azure::enabled() && !matches!(method,
        "ping" | "get_connections" | "test_connection" | "list_databases" | "list_objects"
        | "list_fabric_workspace_items" | "list_explorer_workspace_items" | "list_fabric_workspace_choices"
        | "list_columns" | "script_object" | "er_lineage"
        | "dax_e2e_lineage" | "dax_e2e_lineage_stop" | "dax_list_semantic_models")
    {
        return Err("Headless Azure RPC is limited to metadata and lineage.".into());
    }
    match method {
        "ping" => Ok(json!({ "ok": true, "version": env!("CARGO_PKG_VERSION") })),
        "get_connections" => {
            let scrubbed = store::try_load_connection_metadata()?;
            serde_json::to_value(scrubbed).map_err(|e| e.to_string())
        }
        "save_connection" => {
            let raw_p = parse_rpc_profile(params)?;
            let clear_secrets = params
                .get("clearSecrets")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let conns = store::upsert_connection_with_options(raw_p, clear_secrets)?;
            let scrubbed: Vec<ConnectionProfile> =
                conns.into_iter().map(store::scrub_profile).collect();
            serde_json::to_value(&scrubbed).map_err(|e| e.to_string())
        }
        "delete_connection" => {
            let id = params.get("id").and_then(|v| v.as_str()).ok_or("missing id")?;
            let conns = store::remove_connection(id)?;
            let scrubbed: Vec<ConnectionProfile> =
                conns.into_iter().map(store::scrub_profile).collect();
            serde_json::to_value(&scrubbed).map_err(|e| e.to_string())
        }
        "test_connection" => {
            let p = hydrate_rpc_profile(params)?;
            Ok(Value::String(dispatcher::test_connection(&p).await?))
        }
        "list_databases" => {
            let p = hydrate_rpc_profile(params)?;
            serde_json::to_value(dispatcher::list_databases(&p).await?).map_err(|e| e.to_string())
        }
        "list_objects" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str()).unwrap_or("");
            serde_json::to_value(dispatcher::list_objects(&p, db).await?).map_err(|e| e.to_string())
        }
        "list_fabric_workspace_choices" => {
            let p = hydrate_rpc_profile(params)?;
            serde_json::to_value(streamline_core::fabric::workspace_choices(&p).await?)
                .map_err(|e| e.to_string())
        }
        "list_fabric_workspace_items" | "list_explorer_workspace_items" => {
            let p = hydrate_rpc_profile(params)?;
            let dbs: Vec<String> = params
                .get("databases")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if method == "list_explorer_workspace_items" {
                let connect = params.get("connectFabric").and_then(Value::as_bool).unwrap_or(false);
                let inventory = streamline_core::fabric::explorer_workspace_items(&p, &dbs, connect).await?;
                fabric_targets::remember(&p, &inventory);
                serde_json::to_value(inventory)
            } else {
                serde_json::to_value(dispatcher::list_fabric_workspace_items(&p, &dbs).await?)
            }.map_err(|e| e.to_string())
        }
        "list_columns" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str()).unwrap_or("");
            let schema = params.get("schema").and_then(|v| v.as_str()).unwrap_or("dbo");
            let table = params.get("table").and_then(|v| v.as_str()).unwrap_or("");
            serde_json::to_value(dispatcher::list_columns(&p, db, schema, table).await?)
                .map_err(|e| e.to_string())
        }
        "script_object" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str()).unwrap_or("");
            let schema = params.get("schema").and_then(|v| v.as_str()).unwrap_or("dbo");
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let kind = params.get("kind").and_then(|v| v.as_str()).unwrap_or("VIEW");
            Ok(Value::String(
                dispatcher::script_object_by_id(&p, db, schema, name, kind,
                    params.get("itemId").and_then(Value::as_str)).await?,
            ))
        }
        "execute_query" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let sql = params.get("sql").and_then(|v| v.as_str()).unwrap_or("");
            let read_only = params.get("readOnly").and_then(|v| v.as_bool()).unwrap_or(false);
            if read_only {
                if p.engine == streamline_core::models::EngineKind::PowerBi {
                    streamline_dax::safety::validate_read_only_dax(sql)?;
                } else if !ai::is_read_only_sql(sql) {
                    return Err("Safety gate blocked non-read-only SQL in read-only mode.".to_string());
                }
            }
            let max_rows = params.get("maxRows").and_then(|v| v.as_u64()).unwrap_or(50_000) as usize;
            let est = params.get("estimatedPlan").and_then(|v| v.as_bool()).unwrap_or(false);
            let act = params.get("actualPlan").and_then(|v| v.as_bool()).unwrap_or(false);
            if est && act {
                return Err("Cannot request both estimatedPlan and actualPlan simultaneously.".to_string());
            }
            let res: QueryResultPayload =
                dispatcher::execute_query(&p, db, sql, max_rows, est, act).await?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        "list_activity" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            serde_json::to_value(dispatcher::list_activity(&p, db).await?).map_err(|e| e.to_string())
        }
        "kill_session" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str());
            let sid = params.get("sessionId").and_then(|v| v.as_str()).unwrap_or("");
            Ok(Value::String(dispatcher::kill_session(&p, db, sid).await?))
        }
        "export_results" => {
            let grid: ResultSetGrid =
                serde_json::from_value(params.get("grid").cloned().ok_or("missing grid")?)
                    .map_err(|e| e.to_string())?;
            let path = params.get("path").and_then(|v| v.as_str()).ok_or("missing path")?.to_string();
            let format = params.get("format").and_then(|v| v.as_str()).unwrap_or("csv").to_string();
            let count = tokio::task::spawn_blocking(move || io_transfer::export_result_set(&grid, &path, &format))
                .await
                .map_err(|e| e.to_string())??;
            Ok(json!(count))
        }
        "get_ai_config" => {
            let cfg = ai::load_config()?;
            let has_api_key = !cfg.api_key.trim().is_empty();
            Ok(json!({
                "provider": cfg.provider,
                "endpoint": cfg.endpoint,
                "model": cfg.model,
                "tenant_id": cfg.tenant_id,
                "use_entra_sso": cfg.use_entra_sso,
                "auto_dry_run": cfg.auto_dry_run,
                "has_api_key": has_api_key
            }))
        }
        "save_ai_config" => {
            let mut cfg: ai::AiConfig = serde_json::from_value(
                params.get("config").cloned().ok_or("missing config")?,
            )
            .map_err(|e| e.to_string())?;
            let keep_existing = params
                .get("keepExistingKey")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if cfg.api_key.trim().is_empty() && keep_existing {
                cfg.api_key = ai::load_config()?.api_key;
            }
            ai::save_config(&cfg)?;
            Ok(json!({
                "ok": true,
                "has_api_key": !cfg.api_key.trim().is_empty()
            }))
        }
        "ai_generate_sql" => {
            let req: ai::AiSqlRequest =
                serde_json::from_value(params.get("req").cloned().ok_or("missing req")?)
                    .map_err(|e| e.to_string())?;
            let cfg = ai::load_config()?;
            serde_json::to_value(ai::generate_sql(&cfg, &req).await?).map_err(|e| e.to_string())
        }
        "profile_table" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str()).unwrap_or("");
            let schema = params.get("schema").and_then(|v| v.as_str()).unwrap_or("dbo");
            let table = params.get("table").and_then(|v| v.as_str()).unwrap_or("");
            let lim = params
                .get("sampleLimit")
                .and_then(|v| v.as_u64())
                .unwrap_or(5000) as usize;
            let rep = power_tools::profile_table(&p, db, schema, table, lim).await?;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        "er_lineage" => {
            let p = hydrate_rpc_profile(params)?;
            let db = params.get("database").and_then(|v| v.as_str()).unwrap_or("");
            let max_objs = params
                .get("maxObjects")
                .and_then(|v| v.as_u64())
                .unwrap_or(40) as usize;
            let focus = params
                .get("focusObject")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let schema = params
                .get("schemaFilter")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let g = power_tools::build_er_lineage_scoped(&p, db, max_objs, focus, schema).await?;
            serde_json::to_value(g).map_err(|e| e.to_string())
        }
        "compare_tables" => {
            let mut req: DiffRequest =
                serde_json::from_value(params.get("req").cloned().ok_or("missing req")?)
                    .map_err(|e| e.to_string())?;
            req.source.profile = resolve_authoritative_profile(req.source.profile)?;
            req.target.profile = resolve_authoritative_profile(req.target.profile)?;
            let rep = power_tools::compare_tables(&req).await?;
            serde_json::to_value(rep).map_err(|e| e.to_string())
        }
        "get_explorer_order" => {
            serde_json::to_value(store::try_load_explorer_order()?).map_err(|e| e.to_string())
        }
        "save_explorer_order" => {
            let order: streamline_core::models::ExplorerOrder = serde_json::from_value(
                params.get("order").cloned().ok_or("missing order")?,
            )
            .map_err(|e| e.to_string())?;
            let saved = store::save_explorer_order(&order)?;
            Ok(json!({ "ok": true, "order": saved }))
        }
        "move_connection_with_order" => {
            let conn_id = params.get("connId").and_then(|v| v.as_str()).ok_or("missing connId")?;
            let target_group = params.get("targetGroup").and_then(|v| v.as_str()).unwrap_or("");
            let before_conn_id = params.get("beforeConnId").and_then(|v| v.as_str());
            let (conns, order) =
                store::move_connection_with_order(conn_id, target_group, before_conn_id)?;
            let scrubbed: Vec<ConnectionProfile> =
                conns.into_iter().map(store::scrub_profile).collect();
            Ok(json!({ "connections": scrubbed, "order": order }))
        }
        "rename_connection_group" => {
            let old_group = params.get("oldGroup").and_then(|v| v.as_str()).unwrap_or("");
            let new_group = params.get("newGroup").and_then(|v| v.as_str()).unwrap_or("");
            let (conns, order) = store::rename_connection_group(old_group, new_group)?;
            let scrubbed: Vec<ConnectionProfile> =
                conns.into_iter().map(store::scrub_profile).collect();
            Ok(json!({ "connections": scrubbed, "order": order }))
        }
        "reauthenticate_connection" => {
            let p = hydrate_rpc_profile(params)?;
            let msg = dispatcher::reauthenticate_connection(&p).await?;
            Ok(Value::String(msg))
        }
        "get_snippets" => {
            serde_json::to_value(store::load_snippets()).map_err(|e| e.to_string())
        }
        "save_snippet" => {
            let mut snip: SavedSnippet =
                serde_json::from_value(params.get("snippet").cloned().ok_or("missing snippet")?)
                    .map_err(|e| e.to_string())?;
            if snip.id.trim().is_empty() {
                snip.id = uuid::Uuid::new_v4().to_string();
            }
            let mut all = store::load_snippets();
            if let Some(ex) = all.iter_mut().find(|s| s.id == snip.id) {
                *ex = snip;
            } else {
                all.insert(0, snip);
            }
            store::save_snippets(&all)?;
            serde_json::to_value(&all).map_err(|e| e.to_string())
        }
        "delete_snippet" => {
            let id = params.get("id").and_then(|v| v.as_str()).ok_or("missing id")?;
            let mut all = store::load_snippets();
            all.retain(|s| s.id != id);
            store::save_snippets(&all)?;
            serde_json::to_value(&all).map_err(|e| e.to_string())
        }
        "check_app_update" => {
            let current = params
                .get("currentVersion")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(env!("CARGO_PKG_VERSION"));
            let info = streamline_core::updater::check_for_update(current).await?;
            serde_json::to_value(&info).map_err(|e| e.to_string())
        }
        "download_and_open_update" => {
            let url = params.get("assetUrl").and_then(|v| v.as_str()).ok_or("missing assetUrl")?;
            let name = params.get("assetName").and_then(|v| v.as_str()).ok_or("missing assetName")?;
            let saved = streamline_core::updater::download_and_open_installer(url, name).await?;
            Ok(json!(saved))
        }
        other => {
            if let Some(res) =
                dax_cmd::try_handle_dax_rpc(other, params, hydrate_rpc_profile).await
            {
                res
            } else {
                Err(format!("Unknown RPC method '{}'", other))
            }
        }
    }
}

async fn run_rpc_server() -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    // Start handlers concurrently so a trace can receive its stop request.
    // Queue their handles in input order and bound the backlog behind slow calls.
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let read_requests = async move {
        let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
        while let Some(line) = lines.next_line().await? {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let request = serde_json::from_str::<Value>(line).map(|req| {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                let task = tokio::spawn(async move {
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let params = req.get("params").unwrap_or(&Value::Null);
                    handle_rpc_method(method, params).await
                });
                (id, task)
            });
            if tx.send(request).await.is_err() {
                break;
            }
        }
        Ok::<_, io::Error>(())
    };

    // EOF drops the only sender. Keep writing until every accepted line,
    // including parse errors, has had its turn on stdout.
    let write_replies = async move {
        let mut stdout = tokio::io::stdout();
        while let Some(request) = rx.recv().await {
            let reply = match request {
                Ok((id, task)) => {
                    let mut reply = json!({ "jsonrpc": "2.0", "id": id });
                    match task.await {
                        Ok(Ok(result)) => reply["result"] = result,
                        Ok(Err(msg)) => reply["error"] = json!({ "code": -32000, "message": msg }),
                        Err(_) => {
                            reply["error"] = json!({ "code": -32603, "message": "Internal error" })
                        }
                    }
                    reply
                }
                Err(e) => json!({
                    "jsonrpc": "2.0", "id": null,
                    "error": { "code": -32700, "message": e.to_string() }
                }),
            };
            let payload = format!("{}\n", reply);
            stdout.write_all(payload.as_bytes()).await?;
            stdout.flush().await?;
        }
        Ok(())
    };

    tokio::try_join!(read_requests, write_replies).map_err(|e| format!("RPC I/O failed: {e}"))?;
    Ok(())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if cli.headless_azure {
        streamline_core::headless_azure::enable();
    }
    let res: Result<(), String> = match cli.command {
        Commands::ListConnections { json: as_json } => {
            if as_json {
                scrubbed_connections_json().map(|list| println!("{}", serde_json::to_string_pretty(&list).unwrap()))
            } else {
                store::try_load_connection_metadata().map(|connections| {
                    for c in connections {
                        println!("[{}] {} (db: {}, id: {})", c.engine.as_str().to_uppercase(), c.name, c.database, c.id);
                    }
                })
            }
        }
        Commands::Test { conn } => find_connection(&conn).and_then(|p| {
            futures_block_free(dispatcher::test_connection(&p))
        }),
        Commands::Databases { conn, json: as_json } => match find_connection(&conn) {
            Ok(p) => match dispatcher::list_databases(&p).await {
                Ok(dbs) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&dbs).unwrap());
                    } else {
                        for d in dbs {
                            println!("{}", d);
                        }
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Commands::Objects { conn, db, json: as_json } => match find_connection(&conn) {
            Ok(p) => match dispatcher::list_objects(&p, &db).await {
                Ok(objs) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&objs).unwrap());
                    } else {
                        for o in objs {
                            println!("{}\t{}.{}", o.kind, o.schema, o.name);
                        }
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Commands::FabricItems { conn, db, json: as_json } => {
            fabric_items(&conn, db.as_deref()).await.map(|items| {
                if as_json {
                    println!("{}", json!(items));
                } else {
                    for item in items {
                        println!("{}\t{}\t{}", item.item_type, item.name, item.item_id);
                    }
                }
            })
        }
        Commands::Columns { conn, db, schema, table, json: as_json } => match find_connection(&conn) {
            Ok(p) => match dispatcher::list_columns(&p, &db, &schema, &table).await {
                Ok(cols) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&cols).unwrap());
                    } else {
                        for c in cols {
                            println!(
                                "{}\t{}\t{}{}",
                                c.name,
                                c.data_type,
                                if c.nullable { "NULL" } else { "NOT NULL" },
                                if c.is_primary_key { "\tPK" } else { "" }
                            );
                        }
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Commands::Ddl { conn, db, schema, name, kind, item_id } => match find_connection(&conn) {
            Ok(p) => match dispatcher::script_object_by_id(&p, &db, &schema, &name, &kind, item_id.as_deref()).await {
                Ok(ddl) => {
                    println!("{}", ddl);
                    Ok(())
                }
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        },
        Commands::Explain { conn, db, sql, file, actual, json: as_json } => {
            match (find_connection(&conn), read_sql_input(sql, file)) {
                (Ok(p), Ok(q)) => {
                    let ro_check = if p.engine == streamline_core::models::EngineKind::PowerBi {
                        streamline_dax::safety::validate_read_only_dax(&q)
                    } else if ai::is_read_only_sql(&q) {
                        Ok(())
                    } else {
                        Err("Safety gate blocked explain on non-read-only SQL.".to_string())
                    };
                    match ro_check {
                        Err(e) => Err(e),
                        Ok(()) => match dispatcher::execute_query(&p, db.as_deref(), &q, 100, !actual, actual).await {
                            Ok(res) => {
                                if as_json {
                                    println!("{}", serde_json::to_string_pretty(&res).unwrap());
                                } else if let Some(xml) = res.plan_xml {
                                    println!("{}", xml);
                                } else {
                                    println!("{}", serde_json::to_string_pretty(&res.plan_tree).unwrap());
                                }
                                Ok(())
                            }
                            Err(e) => Err(e),
                        },
                    }
                }
                (Err(e), _) | (_, Err(e)) => Err(e),
            }
        }
        Commands::Query { conn, db, sql, file, format, max_rows, allow_write, export } => {
            match (find_connection(&conn), read_sql_input(sql, file)) {
                (Ok(p), Ok(q)) => {
                    if !allow_write && !ai::is_read_only_sql(&q) {
                        Err("Safety gate blocked non-read-only SQL. Pass --allow-write to execute writes/DDL.".to_string())
                    } else {
                        match dispatcher::execute_query(&p, db.as_deref(), &q, max_rows, false, false).await {
                            Ok(res) => {
                                if let Some(exp_path) = export {
                                    if let Some(grid) = res.result_sets.first() {
                                        let fmt = exp_path
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .unwrap_or("csv");
                                        match io_transfer::export_result_set(
                                            grid,
                                            &exp_path.to_string_lossy(),
                                            fmt,
                                        ) {
                                            Ok(cnt) => eprintln!("Exported {} rows to {:?}", cnt, exp_path),
                                            Err(e) => eprintln!("Export error: {}", e),
                                        }
                                    }
                                }
                                match format {
                                    OutputFormat::Json => {
                                        println!("{}", serde_json::to_string_pretty(&res).unwrap());
                                    }
                                    OutputFormat::Csv => {
                                        if let Some(g) = res.result_sets.first() {
                                            println!("{}", format_grid_csv(g));
                                        }
                                    }
                                    OutputFormat::Markdown => {
                                        if let Some(g) = res.result_sets.first() {
                                            println!("{}", format_grid_markdown(g));
                                        }
                                    }
                                    OutputFormat::Table => {
                                        if let Some(g) = res.result_sets.first() {
                                            println!("{}", format_grid_table(g));
                                        }
                                        for m in &res.messages {
                                            eprintln!("[{}] {}", m.level, m.text);
                                        }
                                    }
                                }
                                Ok(())
                            }
                            Err(e) => Err(e),
                        }
                    }
                }
                (Err(e), _) | (_, Err(e)) => Err(e),
            }
        }
        Commands::Deploy { conn, db, mode, files } => match find_connection(&conn) {
            Ok(p) => {
                let mut outcome = Ok(());
                for f in files {
                    let sql = match std::fs::read_to_string(&f) {
                        Ok(s) => s,
                        Err(e) => {
                            outcome = Err(format!("Failed reading {:?}: {}", f, e));
                            break;
                        }
                    };
                    if matches!(mode, DeployMode::View) {
                        if let Err(e) = validate_view_deploy_sql(&sql) {
                            outcome = Err(format!("{:?}: {}", f, e));
                            break;
                        }
                    }
                    eprintln!("Deploying {:?} ...", f);
                    match dispatcher::execute_query(&p, db.as_deref(), &sql, 100, false, false).await {
                        Ok(res) => {
                            eprintln!("  OK {:?} ({} ms)", f, res.execution_ms);
                        }
                        Err(e) => {
                            outcome = Err(format!("  FAIL {:?}: {}", f, e));
                            break;
                        }
                    }
                }
                outcome
            }
            Err(e) => Err(e),
        },
        Commands::Dax { action } => dax_cmd::run_dax_cli(action, find_connection).await,
        Commands::Ci {
            tmdl,
            report,
            repo,
            before_vpax,
            after_vpax,
            focus,
            max_bpa_errors,
            max_bpa_warnings,
            min_health_score,
            max_size_growth_pct,
            fail_on_unused_measures,
            markdown_out,
            html_out,
            json: as_json,
        } => (|| -> Result<(), String> {
            let cfg = streamline_dax::models::CiGateConfig {
                max_bpa_errors,
                max_bpa_warnings,
                min_health_score,
                max_size_growth_pct,
                fail_on_unused_measures,
            };
            let rep = streamline_dax::ci_gate::evaluate_ci_gate(
                &tmdl,
                report.as_deref(),
                repo.as_deref(),
                before_vpax.as_deref(),
                after_vpax.as_deref(),
                focus.as_deref(),
                &cfg,
            )?;
            if let Some(md_path) = markdown_out {
                std::fs::write(&md_path, rep.markdown_summary.as_bytes())
                    .map_err(|e| format!("Failed writing PR markdown '{}': {}", md_path.display(), e))?;
            }
            if let Some(html_path) = html_out {
                if let Some(ref lineage) = rep.lineage {
                    streamline_dax::DaxEngine::write_e2e_lineage_html_pack(lineage, &html_path)?;
                }
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).map_err(|e| e.to_string())?
                );
            } else {
                println!("{}", rep.markdown_summary);
            }
            if !rep.passed {
                std::process::exit(2);
            }
            Ok(())
        })(),
        Commands::Mcp { allow_write, allow_view_deploy, allow_write_tool } => {
            run_mcp_server(allow_write, allow_view_deploy, allow_write_tool).await
        }
        Commands::Update { download, json: as_json } => {
            match streamline_core::updater::check_for_update(env!("CARGO_PKG_VERSION")).await {
                Ok(info) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&info).unwrap());
                        Ok(())
                    } else if info.update_available {
                        println!(
                            "Update available: v{} -> v{} ({})",
                            info.current_version, info.latest_version, info.platform_label
                        );
                        println!("Release: {}", info.release_url);
                        if let Some(ref brew) = info.brew_command {
                            println!("Homebrew: {}", brew);
                        }
                        if let (true, Some(url), Some(name)) =
                            (download, info.asset_url.as_deref(), info.asset_name.as_deref())
                        {
                            eprintln!("Downloading {} ...", name);
                            match streamline_core::updater::download_and_open_installer(url, name).await {
                                Ok(saved) => {
                                    println!("Downloaded & opened: {}", saved);
                                    Ok(())
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            if !download && info.asset_name.is_some() {
                                println!("Run `streamline update --download` to fetch and open the installer.");
                            }
                            Ok(())
                        }
                    } else {
                        println!(
                            "Streamline Studio v{} is up to date (latest: v{}).",
                            info.current_version, info.latest_version
                        );
                        Ok(())
                    }
                }
                Err(e) => Err(e),
            }
        }
        Commands::Rpc => run_rpc_server().await,
    };

    if let Err(e) = res {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
}

fn futures_block_free<F: std::future::Future<Output = Result<String, String>>>(
    fut: F,
) -> Result<(), String> {
    let msg = tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))?;
    println!("{}", msg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_deploy_guardrail_enforces_create_view_and_blocks_destructive_sql() {
        assert!(validate_view_deploy_sql("CREATE OR ALTER VIEW dbo.vw_test AS SELECT 1 AS a;").is_ok());
        assert!(validate_view_deploy_sql("-- Header comment\nCREATE OR REPLACE VIEW public.vw_test AS SELECT 'DROP TABLE' AS note;\nGO\n").is_ok());
        assert!(validate_view_deploy_sql("SELECT * FROM dbo.users").is_err());
        assert!(validate_view_deploy_sql("CREATE VIEW dbo.v AS SELECT 1; DROP TABLE dbo.users;").is_err());
        assert!(validate_view_deploy_sql("CREATE VIEW dbo.v AS SELECT 1; DROP  TABLE dbo.users;").is_err());
        assert!(validate_view_deploy_sql("-- CREATE VIEW fake\nUPDATE dbo.users SET admin = 1;").is_err());
        assert!(validate_view_deploy_sql("CREATE VIEW dbo.v AS SELECT 1\nGO\nGRANT ALL ON dbo.users TO public;").is_err());
        assert!(validate_view_deploy_sql("CREATE VIEW dbo.v AS SELECT 1; EXEC sp_executesql N'DROP TABLE x';").is_err());
    }

    #[test]
    fn table_formatter_handles_multibyte_utf8_without_panicking() {
        let grid = ResultSetGrid {
            columns: vec![streamline_core::models::ColumnDef {
                name: "msg".into(),
                data_type: "text".into(),
            }],
            rows: vec![vec![Some(format!("🚀 {}", "é—日".repeat(30)))]],
            truncated: false,
            total_rows_read: 1,
        };
        let out = format_grid_table(&grid);
        assert!(out.contains("🚀"));
    }

    #[test]
    fn mcp_schema_includes_deploy_view_and_execute_write_only_when_enabled() {
        let ro = mcp_tools_schema(false, false, false);
        let arr_ro = ro.as_array().unwrap();
        assert!(!arr_ro.iter().any(|t| t["name"] == "deploy_view"));
        assert!(!arr_ro.iter().any(|t| t["name"] == "execute_write"));

        let vd = mcp_tools_schema(false, true, false);
        let arr_vd = vd.as_array().unwrap();
        assert!(arr_vd.iter().any(|t| t["name"] == "deploy_view"));
        assert!(!arr_vd.iter().any(|t| t["name"] == "execute_write"));

        let wt = mcp_tools_schema(false, true, true);
        let arr_wt = wt.as_array().unwrap();
        assert!(arr_wt.iter().any(|t| t["name"] == "deploy_view"));
        assert!(arr_wt.iter().any(|t| t["name"] == "execute_write"));
        let eq = arr_wt.iter().find(|t| t["name"] == "execute_query").unwrap();
        assert!(eq["description"].as_str().unwrap().contains("read-only"));
    }
}
