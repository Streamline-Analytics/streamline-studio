# Streamline Studio — Technical & Agent Reference

- **Project** · Streamline Studio (`v1.2.0`)
- **Maintainer:** Streamline Analytics (SL Analytics Pty Ltd, Melbourne, Australia)
- **Website:** https://www.streamlineanalytics.ai/streamline-studio
- **Repository:** https://github.com/Streamline-Analytics/streamline-studio
- **Latest Releases:** https://github.com/Streamline-Analytics/streamline-studio/releases/latest
- **License** · [Microsoft Public License](../LICENSE)
- **VS Code Marketplace ID:** `streamline-analytics.streamline-studio`
- **Open VSX Registry:** `streamline-analytics/streamline-studio`

---

## 1. Architecture Overview

Streamline Studio is a Cargo workspace built around one shared pure-Rust library (`streamline-core`) powering three surfaces with zero ODBC drivers, zero JVM, and zero Electron:

1. **Desktop App (`src-tauri` — Tauri v2 + offline Monaco Editor):** Native macOS Universal (`.dmg`), Windows x64 (`.msi`/`.exe`), Windows ARM64 (`.exe`), **Windows Portable `.zip` (x64 & ARM64 — zero admin rights / zero UAC)**, Linux x64 (`.deb`/`.AppImage`), and Linux ARM64 (`.deb`).
2. **CLI & MCP Server (`crates/streamline-cli` → `streamline` binary):** Single static binary for terminal workflows, CI/CD view deploys, local AI MCP (`streamline mcp`), and IDE sidecar RPC (`streamline rpc`).
3. **VS Code / Antigravity / Cursor Extension (`vscode-extension` → `.vsix`):** Bundles the native `streamline` binary per platform (`darwin-arm64`, `darwin-x64`, `win32-x64`, `win32-arm64`, `linux-x64`, `linux-arm64`), providing an Activity Bar Object Explorer, `.sql` CodeLens, Webview Results/Plan viewer, and native VS Code Language Model Tools (`streamline_*`).

All three surfaces share `connections.json` and OS Keychain secrets (`com.streamline-analytics.studio`).

---

## 2. Supported Engines (13 Native Engines)

| `engine` enum | Platform | Protocol | Supported `auth_mode` values | Execution Plans |
| :--- | :--- | :--- | :--- | :--- |
| `fabric` | Microsoft Fabric Lakehouse / DW | Async TDS 7.4 (`tiberius`) | `entra_sso`, `azure_cli`, `access_token`, `sql_auth` | `SHOWPLAN_XML`, `SET STATISTICS XML ON`, Missing Indexes |
| `sql_server` | SQL Server / Azure SQL | Async TDS 7.4 (`tiberius`) | `entra_sso`, `sql_auth`, `azure_cli`, `access_token` | `SHOWPLAN_XML`, `SET STATISTICS XML ON`, Missing Indexes |
| `athena` | Amazon Athena | SigV4 + Glue + S3 CSV / Arrow Parquet `UNLOAD` | `aws_sso`, `aws_profile`, `aws_keys` | `EXPLAIN (FORMAT JSON)` (zero-scan), `EXPLAIN ANALYZE` |
| `snowflake` | Snowflake | SQL REST API v2 + Session API | `pat`, `external_browser`, `access_token`, `sql_auth` | `EXPLAIN USING JSON`, `GET_QUERY_OPERATOR_STATS` |
| `databricks` | Databricks SQL (Unity Catalog) | Statement Execution API 2.0 | `pat`, `entra_sso`, `databricks_cli`, `azure_cli` | `EXPLAIN FORMATTED`, `EXPLAIN COST` |
| `postgres` | PostgreSQL / Redshift / Supabase / Neon | Async wire protocol (`tokio-postgres` + TLS) | `sql_auth`, `access_token` | `EXPLAIN (FORMAT JSON)`, `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| `bigquery` | Google BigQuery | BigQuery REST API v2 | `gcloud_cli`, `service_account`, `google_sso`, `access_token` | `dryRun: true` (zero-cost bytes estimate), Stage Tree |
| `duckdb` | DuckDB / MotherDuck | Bundled embedded `libduckdb` | `local_file`, `mother_duck` | `EXPLAIN (FORMAT JSON)`, `EXPLAIN (ANALYZE, FORMAT JSON)` |
| `mysql` | MySQL / MariaDB / Aurora | Async wire protocol (`mysql_async` + TLS) | `sql_auth`, `access_token` | `EXPLAIN FORMAT=JSON`, `EXPLAIN ANALYZE` |
| `clickhouse` | ClickHouse | HTTP `FORMAT JSONCompact` | `sql_auth`, `access_token` | `EXPLAIN PLAN actions=1`, `EXPLAIN PIPELINE` |
| `trino` | Trino / Starburst | Statement REST API `/v1/statement` | `none`, `sql_auth`, `access_token` | `EXPLAIN (FORMAT JSON)`, `EXPLAIN ANALYZE` |
| `sqlite` | SQLite 3 | Bundled `rusqlite` | `local_file` | `EXPLAIN QUERY PLAN` |
| `power_bi` | Power BI and Fabric semantic models | XMLA, Power BI REST and local Power BI Desktop | `entra_sso`, `azure_cli`, `access_token`, `local_desktop` | DAX query plans and server timings where available |

---

## 3. CLI Reference (`streamline`)

```bash
# List saved connections (secrets scrubbed)
streamline list-connections [--json]
streamline fabric-items --conn "<name-or-id>" [--db "<lakehouse>"] [--json]

# Test connectivity
streamline test --conn "<name-or-id>"

# Metadata & DDL inspection
streamline databases --conn "<name>" [--json]
streamline objects --conn "<name>" --db "<db>" [--json]
streamline columns --conn "<name>" --db "<db>" --schema "<schema>" --table "<table>" [--json]
streamline ddl --conn "<name>" --db "<db>" --schema "<schema>" --name "<obj>" --kind VIEW|TABLE

# Zero-scan dry-run / execution plan
streamline explain --conn "<name>" [--db "<db>"] (--sql "<sql>" | --file path.sql) [--actual] [--json]

# Execute SQL (read-only safety gate ON by default; pass --allow-write for DDL/DML)
streamline query --conn "<name>" [--db "<db>"] (--sql "<sql>" | --file path.sql) \
  [--format table|json|csv|markdown] [--max-rows 1000] [--export out.xlsx|out.csv|out.parquet] [--allow-write]

# Deploy SQL files with guardrails (view mode enforces CREATE [OR ALTER|OR REPLACE] VIEW only)
streamline deploy --conn "<name>" [--db "<db>"] --mode view|ddl file1.sql [file2.sql ...]
```

---

### Model refresh

Read the latest runs with `streamline dax refreshes --conn "<name>" --model "<model>" --json`. Match the returned `request_id` to the submission receipt. An HTTP 202 response indicates acceptance. Check the matching history entry for execution status. Never resubmit automatically after an ambiguous response.

For an explicitly approved on-demand Power BI refresh, the `streamline dax refresh` command requires `--allow-write`. Use `--refresh-type standard` for the whole model. Explicit table selections require a processing type. The CLI default `automatic` retains [Microsoft’s processing semantics](https://learn.microsoft.com/en-us/rest/api/power-bi/datasets/refresh-dataset-in-group) and may skip partitions already marked Ready.

### Unattended Fabric checks

```bash
streamline --headless-azure fabric-items --conn "<workspace>" --json
streamline --headless-azure dax e2e-lineage --conn "<workspace>" --model __ALL__ \
  --upstream-code --sql-max-objects 0 --json
streamline --headless-azure mcp
```

- `--headless-azure` uses the existing [Azure CLI session](https://learn.microsoft.com/en-us/cli/azure/account#az-account-get-access-token) for saved Power BI, Fabric and SQL Server profiles configured for Entra SSO or Azure CLI without SSH. It checks the token's tenant and username. A missing value can be filled only from a unique matching identity with a tenant GUID and username in the same named group. If the account is ambiguous, unavailable or expired, the command fails without starting a browser or reading Studio Keychain entries. Renew the Azure CLI session separately if required by the tenant.
- This flag selects authentication for one process. It leaves saved profiles unchanged and retains each command's normal write controls. Headless `rpc` accepts connection checks, inventory, definition previews and lineage requests. It rejects ad hoc profiles and query execution.
- `fabric-items` follows [Fabric workspace inventory pages](https://learn.microsoft.com/en-us/rest/api/fabric/core/items/list-items). Use the returned `item_id` for an unambiguous preview with `streamline ddl --conn "<workspace>" --db "" --name "<name>" --kind COPY_JOB --item-id "<id>"`. The other executable kinds are `NOTEBOOK` and `PIPELINE`. Use the returned `lineage_id` as `--focus` to isolate an item. Other item types remain visible in inventory.
- `--model __ALL__` requests every visible model in a Power BI workspace. `--upstream-code` adds supported Fabric definitions. `--sql-max-objects 0` removes sampling from attached SQL sources, and a positive value sets an explicit per-source budget. Use `--sql-conn`, `--sql-source` or `--auto-attach-sql` to bring in SQL metadata. `--live-reports` is a separate choice. The trace does not execute a notebook, pipeline or Copy Job.
- Inspect `warnings` and `fabric_coverage` together. Coverage counts workspace items with supported definitions before focus filtering. It records definitions loaded, items without static links, unresolved calls, copy destinations, maintenance-only destinations and destinations without a known consumer. The `gaps` map contains reasons keyed by node IDs in the returned diagram. Maintenance edges are excluded from data-flow counts. Column edges carry `confidence`. Inferred SQL foreign keys are name-based hints.
- `sql_database` is a display value for database grouping, including in the portable HTML pack. `sql_reference_only: true` means a definition supplied the name without a matching catalog entry. Do not execute a preview from display labels. Only a live `sql_origin` can identify the saved connection, database, schema and raw object name. Portable exports omit that route.
- For dependency order, group cycles and follow directed reads, writes and calls. Keep distinct databases separate within each step. Exclude `sql_inferred`, `sql_fk`, `code_maintains_table` and `visual_binding` from ranking. Do not infer a tier from a shared workspace name.
- The desktop and extension use the explorer RPC `list_explorer_workspace_items` with `profile`, `databases` and optional `connectFabric`. It returns `items`, the resolved `workspace_id` when available and an optional `notice`. A notice indicates incomplete discovery even when Power BI reports are available. Request `connectFabric: true` only on an explicit sign-in action. `list_fabric_workspace_choices` returns IDs and display names for an explicit Fabric SQL workspace selection. For completeness checks use the strict inventory method instead.
- When a Fabric SQL inventory supplies a semantic model, the extension uses an in-session Power BI target bound to its workspace and item IDs. Refresh the explorer after a sidecar restart or a change of account. Do not persist these targets as saved profiles.
- For parallel RPC traces, send a distinct `tabId` to `dax_e2e_lineage` and reuse it in `dax_e2e_lineage_stop`. Requests without an ID share the default cancellation scope.
- Clients can display large diagrams by mounting only visible nodes and edges. Search the full returned node index. Refresh the workspace or pass `--refresh-cache` to request updated definitions after a change. Treat exported definitions and lineage reports as potentially sensitive metadata.

---

## 4. MCP Server Specification (`streamline mcp`)

Transport: **stdio newline-delimited JSON-RPC 2.0** (`protocolVersion: "2024-11-05"`).

### Client Configuration Example

```json
{
  "mcpServers": {
    "streamline-studio": {
      "command": "streamline",
      "args": ["mcp"]
    }
  }
}
```

The default MCP server keeps SQL queries read-only. Configure the MCP client to require human approval before exposing writes.

- `--allow-view-deploy` exposes the view-only `deploy_view` tool.
- `--allow-write-tool` exposes `execute_write` separately and keeps `execute_query` read-only. A nonempty reason is required. The MCP client must implement any approval prompt.
- `--allow-write` enables writes through `execute_query` and exposes both write tools.

### Selected MCP tools

Use `tools/list` to inspect the complete schema exposed by the running server.

| Tool Name | Required Args | Optional Args | Behavior / Safety |
| :--- | :--- | :--- | :--- |
| `list_connections` | *(none)* | *(none)* | Returns saved connections (id, name, engine, database, host, file_path; secrets scrubbed). |
| `list_databases` | `connection` | *(none)* | Lists databases / datasets / schemas. |
| `list_objects` | `connection`, `database` | *(none)* | Lists tables, views, procedures, and functions. |
| `list_fabric_workspace_items` | `connection` | `database` | Lists workspace inventory with Fabric item IDs and focus IDs for supported types. |
| `list_columns` | `connection`, `database`, `table` | `schema` (default `dbo`) | Returns column name, data_type, nullable, is_primary_key. |
| `script_object` | `connection`, `database`, `name` | `schema`, `kind`, `item_id` | Returns SQL DDL or a Fabric definition preview. Pass an empty database for a workspace without models. |
| `explain_query` | `connection`, `sql` | `database`, `actual` (default `false`) | Runs zero-scan estimated plan (`actual: false`) or actual execution plan (`actual: true`). |
| `execute_query` | `connection`, `sql` | `database`, `max_rows` (default `200`, cap `5000`) | Read-only SQL only (`SELECT`/`WITH`/`SHOW`/`DESCRIBE`/`EXPLAIN`) unless `--allow-write` is set. |
| `deploy_view` | `connection`, `sql` | `database` | Only exposed with `--allow-view-deploy` or `--allow-write`; enforces view-only guardrail. |
| `execute_write` | `connection`, `sql`, `reason` | `database` | Requires `--allow-write-tool` or `--allow-write`. SQL engines only. |
| `list_activity` | `connection` | `database` | Lists active running queries / sessions. |
| `profile_table` | `connection`, `database`, `table` | `schema` (default `dbo`), `sample_rows` (default `5000`, cap `20000`) | Samples up to 20k rows and computes per-column Null %, Distinct count, Min/Max/Avg, and Top-5 value distribution. |
| `er_lineage` | `connection`, `database` | `max_objects` (default 30, 0 for all), `focus_object`, `schema_filter` | Tables, views, inferred foreign keys and view dependencies. |
| `dax_e2e_lineage` | At least one source | `connection`, `model`, `include_upstream_code`, `focus`, `sql_max_objects`, `auto_attach_sql`, `include_live_reports` | Cross-stack graph, coverage, warnings and column mappings. |
| `dax_refresh_history` | `model` | `connection`, `workspace`, `top` | Read refresh history. |
| `dax_refresh` | `model` | `connection`, `workspace`, `refresh_type`, `tables` | Requires `--allow-write` and user approval. Set `refresh_type` to `standard` for on-demand refresh of a Power BI model. |

---

## 4b. Additional tools

1. **Instant Column Data Profiler:** Profile any query result grid or right-click any table/view (`Profile Table (Top 5k)`) for Null %, Distinct counts, Min/Max/Avg, and Top-5 distribution bars.
2. **Cross-Engine Schema & Data Diff:** Compare any two tables/views across the same or different engines (e.g. Bronze vs Silver, Fabric vs Athena, Postgres vs DuckDB) with generated `ALTER TABLE` SQL and key-based row/cell diffs.
3. **DuckDB federation** runs local SQL joins on in-memory tables from participating connections. Export results to XLSX, CSV or Parquet.
4. **Interactive ER Diagram & View Lineage:** Auto-discovers PK/FK relationships and parses View-to-Table SQL references into interactive SVG + 1-click Mermaid `erDiagram` / `flowchart LR` exports.
5. **Parameterized SQL Snippets:** Reusable `{{param:default}}` SQL templates stored locally in `snippets.json` with interactive fill-in modal.
6. **Inline Result Grid Editor:** Stage inline cell edits on query results with exact `UPDATE` SQL preview and safety confirmation before commit.
7. **Pure-Rust SSH Bastion Tunneling:** Transparent local TCP port-forwarding through SSH jump hosts (`russh`, password or private key + passphrase stored in OS Keychain) for private VPC databases (PostgreSQL, MySQL, SQL Server, ClickHouse, Trino) with zero OpenSSH CLI required.

---

## 5. VS Code / Antigravity / Cursor Extension

- **Marketplace ID:** `streamline-analytics.streamline-studio`
- The [extension manifest](../vscode-extension/package.json) declares 14 language model tools covering exploration, read-only queries, DAX, lineage and CI checks. Refresh submission requires a separate explicit action.
- **Commands:** `streamline.executeQuery` (`⌘↵`/`F5`), `streamline.estimatedPlan`, `streamline.actualPlan`, `streamline.selectConnection`, `streamline.newQuery`, `streamline.copyMcpConfig`.
- **RPC Sidecar:** Spawns bundled `bin/streamline rpc` over JSON-RPC 2.0 stdio.

---

## 6. Windows Portable Mode (Zero Admin Rights)

- Artifact names: `Streamline-Studio-windows-x64-portable.zip` and `Streamline-Studio-windows-arm64-portable.zip`.
- Contents: `Streamline Studio.exe`, `streamline.exe`, `portable.txt`, `README-PORTABLE.txt`.
- Detection: If `portable.txt` exists beside the executable (or `STREAMLINE_DATA_DIR` is set), `connections.json` and `ai_config.json` are written to `<exe_dir>/data/`. Secrets are stored in Windows Credential Manager (requires zero admin rights).

---

## 7. Security & Privacy Guarantees

- **OS Keychain Only:** Passwords, PATs, Service Account JSON keys, AI API keys, and per-connection OAuth refresh tokens are stored exclusively in the operating system credential store (macOS Keychain / Windows Credential Manager / Linux Secret Service) and scrubbed from JSON files.
- **Metadata-Only AI Copilot:** BYOK providers (OpenAI, Google Gemini, Azure OpenAI / Foundry via API Key or Entra SSO, Local / OpenAI-Compatible Ollama/LM Studio/vLLM) receive direct HTTPS requests from Rust with schema metadata only — never query result rows.
- **Strict Webview CSP:** Offline Monaco Editor; zero external script/style/CDN loads.
