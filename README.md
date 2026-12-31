# Streamline Studio

Streamline Studio is a desktop SQL and DAX editor, a VS Code extension and a CLI with an MCP server. Explore 13 engines, trace a Power BI visual back to its sources and inspect SQL plans, DAX timings and VertiPaq model size.

Built by [Streamline Analytics](https://www.streamlineanalytics.ai/streamline-studio) · [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=streamline-analytics.streamline-studio) · [Open VSX (Cursor / Antigravity / Windsurf)](https://open-vsx.org/extension/streamline-analytics/streamline-studio) · [Releases](https://github.com/Streamline-Analytics/streamline-studio/releases/latest) · [Roadmap](ROADMAP.md)

**New in 1.2.1** · [Changelog](CHANGELOG.md) · [Download](https://github.com/Streamline-Analytics/streamline-studio/releases/latest)

The CLI and bundled editor sidecar now return pipelined RPC replies in input order and finish pending replies when stdin closes. Run `streamline rpc --help` for the method list and connection profile format.

## Screenshots

### From source systems to a report visual
![Streamline Studio v1.0 End-to-End Cross-Stack Lineage and Mini Report Page Wireframe](docs/screenshots/v10-e2e-lineage-wireframe.png)

### SQL Editor, Multi-Engine Object Explorer & Visual Execution Plan
![Streamline Studio SQL Editor and Actual Execution Plan](docs/screenshots/editor-execution-plan.png)

### Instant Column Data Profiler
![Streamline Studio Column Data Profiler](docs/screenshots/column-profiler.png)

### Focused ER Diagram & View Lineage
![Streamline Studio ER Diagram and View Lineage](docs/screenshots/er-diagram-lineage.png)

## Trace a Fabric workspace

Expand a saved Power BI or Fabric SQL connection in Object Explorer. It groups reports, semantic models, Copy Jobs, pipelines, notebooks, ML items and other inventory by type. Matching storage items and SQL endpoints share a database row. Hold the pointer over it to see its type. A workspace can contain code even when it has no semantic models.

- If Fabric discovery is unavailable, you can still use the Power BI models and reports the account can read. **Connect Fabric** requests separate access when the active session cannot supply it. An HTTP 404 alone doesn't identify a workspace's licence.
- When several Fabric workspaces have the same database name, Studio checks their SQL servers. If there’s no unique match, use **Choose workspace**. In the desktop app, use **Browse workspaces** in **Edit Connection**, select the ID and save.
- Right-click a supported item and choose **Trace Fabric Item End-to-End**. Open **Fabric coverage** to review missing definitions, unresolved calls and destinations where only maintenance was detected.

In the desktop **Trace** view, use **Add source** to add SQL or Athena connections. Pick the Glue database for each Athena source. If the list is empty, use **Retry** or sign in again. **Trace setup** folds away after the first successful trace. Reopen it to adjust the scope, include reports and upstream code, or attach local files.

Choose **All** for the full visible SQL catalog or select a smaller sample. Swimlanes group tables by database at each processing step. A second Silver lane means a later step produces more Silver tables. Reads, writes and calls determine the order. Dotted name matches, foreign keys and maintenance activity don’t determine it. **Reference only** marks an object mentioned in a definition that wasn't matched in the loaded catalog. SQL previews require an actual catalog match.

Search and focus operate on the loaded graph. A missing consumer means the trace found no evidence in the selected sources. Runtime parameters, other workspaces and access restrictions can affect what is visible.

### Check or request a model refresh

Right-click a semantic model under Fabric or Power BI and open **Refresh History**. **Reload** only reads the latest runs. To request a standard on-demand refresh, select **Trigger Refresh**, check the model and connection, and confirm. Power BI capacity and permissions apply.

Keep the panel open to follow the request. Studio checks history for the matching ID and highlights that row. If Power BI accepts the request but no matching run appears, check the Power BI service before submitting another request. Closing the panel stops the checks and leaves any server-side refresh running.

For a failed run, expand **Details** to see the request ID and available diagnostic codes. Power BI labels standard API requests **ViaApi** and interactive portal requests **OnDemand**. If one succeeds and another fails, compare their start times and request IDs with the service or gateway logs. Studio never resubmits a refresh automatically.

### Unattended checks with Azure CLI

With an existing matching Azure CLI session, use a saved connection by name or ID.

```bash
streamline --headless-azure fabric-items --conn "<workspace>" --json
streamline --headless-azure dax e2e-lineage --conn "<workspace>" --model __ALL__ \
  --upstream-code --sql-max-objects 0 --json
```

The flag applies to the current command. It leaves saved profiles and Keychain permissions unchanged. See [account matching, coverage fields and MCP options](docs/AGENT-REFERENCE.md#unattended-fabric-checks).

## Supported Engines (13 Native Engines — SQL + DAX)

| Engine | Protocol (Pure Rust / Embedded) | Authentication | Execution Plans & Diagnostics |
| :--- | :--- | :--- | :--- |
| **Power BI / Fabric Semantic Models (DAX)** | Pure-Rust `[MS-XMLA]` SOAP over HTTPS, Power BI REST `executeQueries` + `INFO.VIEW.*()`, Offline PBIP/TMDL & Local Power BI Desktop `[MS-SSAS-T]` / `[MS-BINXML]` TCP | **Entra ID Browser SSO (MFA)** with **Bulk Workspace Discovery**, Azure CLI (`az login`), Bearer Token, Local PBI Desktop auto-attach & External Tools | **End-to-End Cross-Stack Lineage** (16 SQL + 24 Power BI Workspaces → Views → M/DirectLake → DAX → PBIP Reports), **Best Practice Analyzer (36 rules)**, **Measure Dependency & Blast-Radius Graph**, **Before/After `.vpax` Diff**, **Concurrent Load Tester**, **Server Timings** (FE/SE/xmSQL/`CALLBACKDATAID`), **DAX Query Plans**, **All Queries Live Trace**, **VertiPaq Analyzer**, **Refresh History**, **@Params**, **HTML Audit Export** & Offline Rust DAX Formatter |
| **Microsoft Fabric Lakehouse / DW** | Async TDS 7.4 (`tiberius`) + gateway routing | **Entra ID Browser SSO (MFA)**, Azure CLI (`az login`), Bearer Token | Visual `SHOWPLAN_XML` + Actual Stats + Missing Indexes |
| **SQL Server / Azure SQL** | Async TDS 7.4 (`tiberius`) | **Entra ID Browser SSO (MFA)**, SQL Auth, Azure CLI, Bearer Token | Visual `SHOWPLAN_XML` + Actual Stats + Missing Indexes |
| **Amazon Athena** | Native SigV4 + Glue + S3 CSV / Arrow Parquet `UNLOAD` ([`athena-odbc-rs`](https://github.com/Streamline-Analytics/athena-odbc-rs)) | **Native AWS IAM Identity Center Browser SSO**, `~/.aws` profiles, Access Keys | Visual `EXPLAIN (FORMAT JSON)` (zero-scan) + `EXPLAIN ANALYZE` |
| **Snowflake** | SQL REST API v2 + Session API | **PAT**, **External Browser SSO**, OAuth, Password | Visual `EXPLAIN USING JSON` + `GET_QUERY_OPERATOR_STATS` |
| **Databricks SQL** | Statement Execution API 2.0 (Unity Catalog) | **PAT**, **Entra ID Browser SSO (MFA)**, Databricks CLI OAuth, Azure CLI | Visual Spark/Photon `EXPLAIN FORMATTED` + `EXPLAIN COST` |
| **PostgreSQL / Redshift / Supabase / Neon** | Async wire protocol (`tokio-postgres` + TLS) | Password, Token (OS Keychain) | Visual `EXPLAIN (FORMAT JSON)` + `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| **Google BigQuery** | REST API v2 (`reqwest`) | **Google OAuth2 Browser SSO (PKCE)**, Service Account JSON (RS256 JWT), `gcloud` CLI ADC, Bearer Token | Zero-cost `dryRun` (estimated bytes) + Actual Stage Tree |
| **DuckDB / MotherDuck** | Bundled embedded DuckDB (`libduckdb`) | Local `.duckdb` / `:memory:` / Parquet / CSV / JSON, MotherDuck Token | Visual `EXPLAIN (FORMAT JSON)` + `EXPLAIN (ANALYZE, FORMAT JSON)` |
| **MySQL / MariaDB / Aurora** | Async wire protocol (`mysql_async` + TLS) | Password, Token (OS Keychain) | Visual `EXPLAIN FORMAT=JSON` + `EXPLAIN ANALYZE` |
| **ClickHouse** | Native HTTP JSONCompact API (`reqwest`) | User / Key / Password, TLS | Visual `EXPLAIN PLAN` + `EXPLAIN PIPELINE` |
| **Trino / Starburst** | Statement REST API `/v1/statement` | Basic Auth, Bearer Token, `X-Trino-User` | Visual `EXPLAIN (FORMAT JSON)` + `EXPLAIN ANALYZE` |
| **SQLite** | Bundled SQLite 3 (`rusqlite`) | Local `.sqlite` / `.db` / `:memory:` | Visual `EXPLAIN QUERY PLAN` |

## Three Ways to Use Streamline Studio

1. **Desktop App (macOS, Windows, Linux + Windows Portable ZIP):**
   - **macOS (Homebrew Cask):** `brew install --cask streamline-analytics/tap/streamline-studio` or download the universal `.dmg` for Apple Silicon and Intel. Gatekeeper may block builds with an ad hoc signature and no Apple notarization.
   - **Windows Portable `.zip` (x64 & ARM64):** Extract anywhere and double-click `Streamline Studio.exe` — **zero admin rights, zero installer, zero UAC prompt** (stores non-secret config in `./data`, secrets in Windows Credential Manager).
   - **Standard installers** include Windows x64 MSI, Windows x64 and ARM64 EXE, Linux x64 and ARM64 DEB and Linux x64 AppImage (Sigstore / SLSA build provenance attestations + `SHA256SUMS`, verifiable via `gh attestation verify <file> --owner Streamline-Analytics`).
   - Linux desktop packages, CLI binaries and extension helpers are built on Ubuntu 24.04 for both x64 and ARM64.
2. **VS Code / Antigravity / Cursor Extension (`.vsix`):**
   - Unified Activity Bar Object Explorer across all 13 engines, `.sql` & `.dax` CodeLens (`Execute` / `Est. Plan` / `Act. Plan` / `Server Timings` / `Format DAX` / `Benchmark`), offline `.vpax` viewer, All Queries Live Trace, Define Measure + Dependencies, Calculation Groups, results grid with XLSX/CSV/Parquet export, and built-in **Language Model Tools (`streamline_*`)** so your editor's existing AI login works immediately.
3. **`streamline` CLI & MCP Server (`streamline mcp`):**
   - Install via Homebrew (`brew install streamline-analytics/tap/streamline`) or GitHub Releases. Replace `pyodbc`, ODBC Driver 18, and ad-hoc Python query scripts with one single native binary sharing your Streamline Studio connections & OS Keychain SSO auth:
   ```bash
   streamline list-connections
   streamline query --conn "Prod Fabric" --db Analytics --sql "SELECT TOP 10 * FROM dbo.orders" --format markdown
   streamline explain --conn "Prod BigQuery" --sql "SELECT * FROM analytics.events"
   streamline deploy --conn "Prod Fabric" --db Analytics --mode view "views/vw_sales.sql"
   streamline dax models --workspace "Sales Analytics"
   streamline dax vertipaq --workspace "Sales Analytics" --model "Sales Model" --export-vpax sales.vpax
   streamline dax import-vpax --file sales.vpax
   streamline dax all-queries --workspace "Sales Analytics" --model "Sales Model" --duration 30
   streamline dax export-data --workspace "Sales Analytics" --model "Sales Model" --tables "Sales,DimDate" --format parquet --output-dir ./export
   streamline dax query --workspace "Sales Analytics" --model "Sales Model" --query "EVALUATE TOPN(10, 'Sales')" --timings --plan
   streamline dax benchmark --workspace "Sales Analytics" --model "Sales Model" --file query.dax --cold 3 --warm 5
   streamline dax format --file measure.dax
   streamline mcp                    # Read-only MCP server (SQL + DAX + VertiPaq tools)
   streamline mcp --allow-view-deploy # Allow safe CREATE [OR ALTER] VIEW deploys
   ```
   - For scripts and editor integrations, `streamline rpc` accepts newline-delimited JSON-RPC over stdio. Run `streamline rpc --help` or see the [method reference and query examples](docs/AGENT-REFERENCE.md#rpc-sidecar).

## Key Features

- **SSMS-style Object Explorer:** Hierarchical Databases/Datasets/Schemas with separate **Tables**, **Views**, **Stored Procedures**, and **Functions** folders, instant search, right-click `Select Top 1000`, `View Definition`, `Script as CREATE OR ALTER`, `Count Rows`, and column/PK inspection.
- **Offline Monaco SQL Editor:** Bundled locally (zero CDN calls), alias-aware IntelliSense (toggleable in Settings), SQL Formatter (`⇧⌥F`), Open/Save `.sql` (`⌘O`/`⌘S`), searchable Query History (`⌘H`), multi-tab workspace (`⌘T`), `⌘↵`/`F5` run selection, multi-batch `GO` splitting, and cancellation.
- **Estimated & Actual Execution Plan Viewer:** Unified visual operator tree across all 13 engines with Actual Rows & Elapsed Time, Missing Index recommendations, click-and-drag pan, zoom, and Raw XML/JSON/Text toggle.
- **Cross-stack lineage** follows supported Fabric, SQL, local repository, Power BI and report definitions. Check coverage and warnings before using a trace to assess the impact of a change.
- **Cross-Platform TMDL & Live XMLA Measure Authoring Lite (macOS / Windows / Linux):** Edit DAX measure expressions, descriptions, format strings, and display folders with side-by-side diff preview, automatic 36-rule BPA pre-check, atomic TMDL write, and TMSL `createOrReplace` deploy.
- **PR Impact & Quality Gate (`streamline ci`) & Drift Snapshots:** Run automated CI checks combining E2E blast radius, 36-rule BPA, `.vpax` diff, and Markdown PR summaries alongside Model Memory & Schema Drift Snapshots.
- **DAX tools for Power BI and Fabric:** Offline `.vpax` archive viewer (with native OS `.vpax` file association & double-click open), **All Queries Live Multi-Session Trace** (`<Subscribe>` + Test Ping + opt-in Clear Cache on Start), **Export Data Wizard** (multi-table + column cherry-picking to CSV, CSV UTF-8 BOM, Excel `.xlsx`, Parquet, or direct SQL Server / Fabric Table), **Visual DAX Query Builder**, **Define Measure + All Dependencies**, **Calculation Groups**, collapsible/searchable Query Plans, Server Timings JSON/CSV export, and automatic Windows Power BI Desktop External Tools registration.
- **Bring-Your-Own-AI SQL & DAX Copilot (`⌘K`):** Connect your own **OpenAI**, **Google Gemini**, **Azure OpenAI / Microsoft Foundry** (API Key or Entra ID Browser SSO), or **Local / OpenAI-Compatible** (Ollama, LM Studio, vLLM) model directly from Rust. Metadata-only (0 rows sent), automatic zero-scan `Est. Plan` dry-run validation & self-healing, **Explain Plan**, DAX measure rewriting, and strict read-only safety gate.
- **Power-User Analytics Suite (All 13 Engines):**
  - **Instant Column Data Profiler:** 1-click Null %, Distincts, Min/Max/Avg, and Top-5 distribution bars on any result grid or table.
  - **Cross-Engine Schema & Data Diff:** Compare any two tables across environments or clouds with generated `ALTER TABLE` migration SQL and key-based row/cell diffs.
  - **Cross-Engine Federation (Embedded DuckDB):** Pull tables/queries from multiple engines and `JOIN` them locally inside embedded DuckDB in milliseconds.
  - **Interactive ER Diagram & View Lineage:** Auto-inferred PK/FK relationships and View-to-Table SQL dependency graphs with Mermaid `erDiagram` and `flowchart LR` export.
  - **Parameterized SQL Snippets:** Reusable `{{param:default}}` SQL templates with interactive parameter prompts.
  - **Inline Result Grid Editor:** Stage cell edits in-place and preview exact `UPDATE` SQL before committing.
  - **Pure-Rust SSH Bastion Tunneling (`russh`):** Connect to private VPC Postgres, MySQL, SQL Server, ClickHouse, and Trino servers through jump hosts with zero external OpenSSH CLI dependency.
- **Live Activity Monitor & Native Export/Import:** Inspect running sessions and kill runaway queries; export any grid to **Excel (`.xlsx`)**, **CSV**, or **Apache Parquet**; bulk-import CSV/Excel into SQL Server / Fabric.

## Security Architecture

- **OS Keychain Secret Storage:** Passwords, PATs, Service Account JSON keys, AI keys, and per-connection OAuth refresh tokens are stored exclusively in OS Keychain (macOS Keychain / Windows Credential Manager / Linux Secret Service) and scrubbed from `connections.json` / `ai_config.json`.
- **Local-First Privacy:** Direct HTTPS to your databases and chosen AI provider with zero telemetry or proxy servers. Only schema metadata is sent to AI — never query result rows.
- **Strict Webview CSP:** Offline-only Content Security Policy with zero external CDN loads.

## Build & Test from Source

Prerequisites: [Rust](https://rustup.rs/) (stable) and Node.js 22.13 or later.

```bash
npm ci
npm test
npm run build
npm --prefix vscode-extension ci
npm --prefix vscode-extension test
cargo test --workspace --locked            # All 13 engines + CLI/MCP unit & mock-HTTP tests
cargo build --release -p streamline-cli
npx tauri build --bundles app     # Native macOS Streamline Studio.app
```

## License & Trademarks

- **Source Code:** [Microsoft Public License (Ms-PL)](LICENSE) — includes an explicit **No Trademark License** clause (Section 3(A)).
- **Brand, Name & Logo Rights:** The **Streamline Studio** and **Streamline Analytics** names, logos, and icons are **All Rights Reserved** and are not licensed for reuse in forks or modified distributions — see [TRADEMARKS.md](TRADEMARKS.md).
