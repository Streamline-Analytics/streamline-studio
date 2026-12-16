# Streamline Studio — Technical & Agent Reference

- **Project:** Streamline Studio (`v0.5.0`)
- **Maintainer:** Streamline Analytics (SL Analytics Pty Ltd, Melbourne, Australia)
- **Website:** https://www.streamlineanalytics.ai/streamline-studio
- **Repository:** https://github.com/Streamline-Analytics/streamline-studio
- **Latest Releases:** https://github.com/Streamline-Analytics/streamline-studio/releases/latest
- **License:** MIT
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

## 2. Supported Engines (12 Native Engines)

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

---

## 3. CLI Reference (`streamline`)

```bash
# List saved connections (secrets scrubbed)
streamline list-connections [--json]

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

Optional CLI flags:
- `--allow-view-deploy`: Exposes `deploy_view` (strictly requires `CREATE [OR ALTER|OR REPLACE] VIEW` and rejects `DROP TABLE`, `TRUNCATE TABLE`, `DELETE FROM`).
- `--allow-write`: Disables the read-only safety gate on `execute_query` (and enables `deploy_view`).

### Exposed MCP Tools

| Tool Name | Required Args | Optional Args | Behavior / Safety |
| :--- | :--- | :--- | :--- |
| `list_connections` | *(none)* | *(none)* | Returns saved connections (id, name, engine, database, host, file_path; secrets scrubbed). |
| `list_databases` | `connection` | *(none)* | Lists databases / datasets / schemas. |
| `list_objects` | `connection`, `database` | *(none)* | Lists tables, views, procedures, and functions. |
| `list_columns` | `connection`, `database`, `table` | `schema` (default `dbo`) | Returns column name, data_type, nullable, is_primary_key. |
| `script_object` | `connection`, `database`, `name` | `schema`, `kind` (default `VIEW`) | Returns CREATE SQL definition. |
| `explain_query` | `connection`, `sql` | `database`, `actual` (default `false`) | Runs zero-scan estimated plan (`actual: false`) or actual execution plan (`actual: true`). |
| `execute_query` | `connection`, `sql` | `database`, `max_rows` (default `200`, cap `5000`) | Read-only SQL only (`SELECT`/`WITH`/`SHOW`/`DESCRIBE`/`EXPLAIN`) unless `--allow-write` is set. |
| `deploy_view` | `connection`, `sql` | `database` | Only exposed with `--allow-view-deploy` or `--allow-write`; enforces view-only guardrail. |
| `list_activity` | `connection` | `database` | Lists active running queries / sessions. |
| `profile_table` | `connection`, `database`, `table` | `schema` (default `dbo`), `sample_rows` (default `5000`, cap `20000`) | Samples up to 20k rows and computes per-column Null %, Distinct count, Min/Max/Avg, and Top-5 value distribution. |
| `er_lineage` | `connection`, `database` | *(none)* | Discovers tables, views, PK/FK constraints, and view SQL dependencies; returns Mermaid `erDiagram` and `flowchart LR` source. |

---

## 4b. Power-User Suite (All 12 Engines — v0.5.0)

1. **Instant Column Data Profiler:** Profile any query result grid or right-click any table/view (`Profile Table (Top 5k)`) for Null %, Distinct counts, Min/Max/Avg, and Top-5 distribution bars.
2. **Cross-Engine Schema & Data Diff:** Compare any two tables/views across the same or different engines (e.g. Bronze vs Silver, Fabric vs Athena, Postgres vs DuckDB) with generated `ALTER TABLE` SQL and key-based row/cell diffs.
3. **Cross-Engine DuckDB Federation:** Execute queries across any subset of the 12 engines, materialize them as in-memory DuckDB tables, and run local SQL `JOIN`s across clouds with XLSX/CSV/Parquet export.
4. **Interactive ER Diagram & View Lineage:** Auto-discovers PK/FK relationships and parses View-to-Table SQL references into interactive SVG + 1-click Mermaid `erDiagram` / `flowchart LR` exports.
5. **Parameterized SQL Snippets:** Reusable `{{param:default}}` SQL templates stored locally in `snippets.json` with interactive fill-in modal.
6. **Inline Result Grid Editor:** Stage inline cell edits on query results with exact `UPDATE` SQL preview and safety confirmation before commit.
7. **Pure-Rust SSH Bastion Tunneling:** Transparent local TCP port-forwarding through SSH jump hosts (`russh`, password or private key + passphrase stored in OS Keychain) for private VPC databases (PostgreSQL, MySQL, SQL Server, ClickHouse, Trino) with zero OpenSSH CLI required.

---

## 5. VS Code / Antigravity / Cursor Extension

- **Marketplace ID:** `streamline-analytics.streamline-studio`
- **Registered Language Model Tools:** `streamline_list_connections`, `streamline_list_objects`, `streamline_list_columns`, `streamline_explain_query`, `streamline_execute_query` (read-only safety gate enforced).
- **Commands:** `streamline.executeQuery` (`⌘↵`/`F5`), `streamline.estimatedPlan`, `streamline.actualPlan`, `streamline.selectConnection`, `streamline.newQuery`, `streamline.copyMcpConfig`.
- **RPC Sidecar:** Spawns bundled `bin/streamline rpc` over JSON-RPC 2.0 stdio.

---

## 6. Windows Portable Mode (Zero Admin Rights)

- Artifact names: `Streamline-Studio-windows-x64-portable.zip` and `Streamline-Studio-windows-arm64-portable.zip`.
- Contents: `Streamline Studio.exe`, `streamline.exe`, `portable.txt`, `README-PORTABLE.txt`.
- Detection: If `portable.txt` exists beside the executable (or `STREAMLINE_DATA_DIR` is set), `connections.json` and `ai_config.json` are written to `<exe_dir>/data/`. Secrets are stored in Windows Credential Manager (requires zero admin rights).

---

## 7. Security & Privacy Guarantees

- **OS Keychain Only:** Passwords, PATs, Service Account JSON keys, AI API keys, and per-connection OAuth refresh tokens are stored exclusively via `keyring` (macOS Keychain / Windows Credential Manager / Linux Secret Service) and scrubbed from JSON files.
- **Metadata-Only AI Copilot:** BYOK providers (OpenAI, Google Gemini, Azure OpenAI / Foundry via API Key or Entra SSO, Local / OpenAI-Compatible Ollama/LM Studio/vLLM) receive direct HTTPS requests from Rust with schema metadata only — never query result rows.
- **Strict Webview CSP:** Offline Monaco Editor; zero external script/style/CDN loads.
