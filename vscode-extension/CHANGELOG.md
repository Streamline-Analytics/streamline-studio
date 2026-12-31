# Changelog

All notable changes to the **Streamline Studio** VS Code / Cursor / Antigravity extension.

## 1.2.1

- The bundled RPC server now returns one reply per request in input order, including when several calls arrive together or stdin closes with work pending.
- Profile errors list the required fields. Run the bundled CLI with `rpc --help` for the method list and an example profile.

## 1.2.0

### Fabric and Power BI

- Expand Fabric semantic models to browse their tables and measures. Right-click for the same model commands available through a Power BI connection. The extension binds each model to the workspace and item IDs returned by Fabric.
- When you work across tenants, model tools use the account that opened the Fabric workspace. Refresh history uses the model IDs directly and explains any permission errors.
- Reload history from the model panel or confirm a standard on-demand refresh in the editor. Studio tracks the matching request ID, highlights its row and checks status without sending another refresh.
- Failed refreshes show a short explanation, including the underlying gateway message when available. Expand **Details** to see the request ID, error codes and attempt information.
- Browse Copy Jobs, data pipelines, notebooks, reports, ML items and other workspace objects in typed folders. Matching storage items and SQL endpoints share one database row. Ambiguous matches stay separate.
- Keep Power BI models visible when Fabric discovery fails. Reconnect explicitly or choose a workspace when several have the same database names.
- See when an explorer filter hides every object and clear it from the empty result.

### Lineage and editing

- Combine Microsoft Fabric with Amazon Athena and select Glue databases in the editor picker. Retry failed discovery or choose the saved database explicitly.
- Trace Copy Jobs by item ID. Review coverage, distinguish unresolved references from catalog objects and follow dependencies across database-specific swimlanes.
- Keep large diagrams and long inspectors scrollable. Preview SQL against its original catalog. Cancel one trace without affecting another.
- Use the bundled CLI and MCP server with shared discovery, read-only checks, scoped credentials and clearer errors.

## 1.1.0

- Added runtime lineage, automatic SQL source matching for model traces and column-level highlighting.
- Added connection ordering, local timestamps and sign-in retry for expired sessions.

## 1.0.1

- Fixed read-only SQL classification for scalar `REPLACE()` expressions.

## 1.0.0

> **Note (Active WIP):** Full **Upstream Notebooks / Pipelines / Procs → Source Systems** static parsing and **Live Service Report** lineage in `v1.0.0` are an active **Work in Progress (WIP)**. Static code parsing covers common real-world Fabric, Databricks, Snowflake, dbt, Glue, and Tier 2 patterns today; runtime catalog lineage (Databricks Unity Catalog `system.access.table_lineage`, Snowflake `ACCESS_HISTORY`, dbt `manifest.json`, BigQuery Dataplex, and Fabric OpenLineage / Delta logs) is planned for `v1.1.0` to close dynamic-code edge cases. Feedback and issue reports are very welcome!

### Full-Stack Lineage (Source Systems → Exact Chart Wireframe), Cross-Platform Measure Authoring & CI Gate
- **Live Power BI / Fabric Report Discovery & Interactive Mini Report Page Wireframe:**
  - Flipped report lineage stage order to **`DAX Measures → Report Pages (Visible / Hidden / Tooltip / Drillthrough badges) → Report Visuals`** (exact chart title, visual type, hidden flag, and binding roles: `Values/Axis`, `Tooltip`, `Visual/Page/Report Filter`, `Conditional Formatting`).
  - Added direct `.pbix` ZIP (`Report/Layout`) parsing alongside local PBIP/PBIR/`report.json`, plus opt-in **Live Service Report Discovery** (`GET /groups/{id}/reports` matched strictly per Semantic Model via Fabric `getDefinition` + in-memory `.pbix` Export fallback with in-memory caching and `Refresh Cache`).
  - Interactive **Mini Report Page Wireframe** highlights exact charts bound to the focused measure/visual and lets you click out-of-focus charts to inspect their bindings or re-focus on them in one click.
- **Upstream Source Systems → Notebooks / Pipelines / Procs across all 13 Engines (WIP):**
  - Per-hop **ALAP-compacted Medallion Swimlanes** (`Source Systems → Bronze Notebooks/Pipelines → Bronze Tables → Silver Notebooks → Silver Tables → SQL Views → Semantic Models → DAX Measures → Report Pages → Report Visuals`) with strict database/schema boundary matching and automatic `schema.table` disambiguation.
  - Supports **Fabric PySpark Notebooks & Data Pipelines** (including workspace-level Notebooks & Pipelines folders in Object Explorer, custom SQL write helpers, and metadata-driven `TABLE_CONFIG`/`OBJECT_CONFIG` dicts), **Databricks Notebooks & Jobs**, **Snowflake Tasks / Dynamic Tables / Streams / Procs / External Stages**, **AWS Glue ETL Jobs**, **SQL Server / Azure SQL Procs / PolyBase / Linked Servers**, **BigQuery Routines / Scheduled Queries / BigLake**, all **Tier 2** engines (Postgres/Redshift, MySQL, ClickHouse, Trino, DuckDB, SQLite), plus **Universal Local Repo Folder attach** (`.ipynb`, `.py`, `.sql`, dbt).
- **Unused Measures & Orphan Columns Audit + Offline Interactive HTML Lineage Pack:**
  - Audits unused DAX measures and orphan columns across traced models + reports, and exports a **self-contained, zero-CDN, XSS-safe Interactive HTML Lineage & Audit Pack**.
- **Cross-Platform TMDL & Live XMLA Measure Authoring Lite (macOS, Windows, Linux):**
  - Edit DAX measure expressions, descriptions, format strings, and display folders with side-by-side diff preview, automatic 36-rule BPA pre-check, atomic TMDL writes, and TMSL `createOrReplace` deploy.
- **PR Impact & Quality Gate (`streamline ci`), Drift Snapshots & Expanded AI Tools (14 Native LM Tools):**
  - Added `streamline ci` (E2E blast radius + 36-rule BPA + `.vpax` diff + Markdown PR summary), Model Memory & Schema Drift Snapshots, `streamline_er_lineage` & `streamline_ci_gate` LM/MCP tools, real sidecar trace cancellation (`dax_e2e_lineage_stop`), and `THIRD_PARTY_NOTICES.md`.

## 0.8.0

### End-to-End Cross-Stack Lineage, Multi-Workspace Power BI & Pure-Rust DAX Differentiators
- **End-to-End Cross-Stack Data Lineage (`SQL → Views → Partitions / M / DirectLake → Semantic Models → DAX Measures → PBIP Report Visuals & Pages`):**
  - Trace across **up to 16 upstream Tier 1 & Tier 2 SQL Workspaces / Lakehouses / Databases** (Fabric, Databricks, Snowflake, SQL Server, Athena, Postgres, BigQuery, DuckDB, MySQL, ClickHouse, Trino, SQLite) and **up to 24 Power BI Workspaces (up to 60 Semantic Models)** simultaneously!
  - Full Power BI connector zoo: DirectLake, SQL, Fabric, Databricks, Snowflake, BigQuery, Athena, Chained/Composite Semantic Models, Gen1/Gen2 Dataflows, 2-hop Excel Workbooks (`Workbook → Sheet/Table → Model Table`), SharePoint, CSV/Parquet/JSON, OData, REST APIs, Dataverse, Salesforce, Oracle, SAP, and static Enter Data tables (with automatic secret/SAS query-string redaction).
  - **Interactive Inspector Drawer & Multi-Hop Swimlanes (Desktop + Cursor / VS Code):** Click any node to spotlight its transitive upstream & downstream blast radius, inspect formatted Power Query M with auto-indented embedded `SELECT ... FROM ...` SQL, read measure/table/column descriptions with Expand/Minimize controls, filter columns with data-type badges, and click **`▶ Run DAX`** / **`▶ Preview Top 100`** to run directly into Streamline Results!
  - **Mouse Pan & Pinch/⌘+Scroll Zoom:** Figma/VS Code-style drag-to-pan, cursor-anchored pinch or `⌘/Ctrl + Scroll` zoom, and `− / % / + / Fit / 1:1` HUD across E2E Lineage, DAX Measure Lineage, and SQL ER & View Lineage.
- **Bulk-Connect Power BI Workspaces & Connection Folders:** Discover all accessible Power BI / Fabric workspaces via Entra ID Browser SSO, tick any or all (XMLA / Pro), assign to a Connection Folder / Client Group, and trace **`★ All Power BI Workspaces`** or **`★ All in Folder: <Folder>`** in one click.
- **8 New Pure-Rust DAX Differentiators (Desktop + CLI + MCP + VS Code / Cursor):**
  - **Best Practice Analyzer (36 Rules)** with Health Score (0–100) across live XMLA/REST models, offline `.vpax` archives, and local Git PBIP/TMDL folders.
  - **Offline PBIP / TMDL Folder Mode** (zero Power BI Service connection required, auto-discovers sibling `.Report` PBIR visuals & pages).
  - **Interactive DAX Measure Dependency & Blast-Radius Graph** with cycle detection and Mermaid export.
  - **Before vs. After `.vpax` VertiPaq Diff** (memory savings, encoding changes, added/removed/modified measures, resolved diagnostics).
  - **Concurrent DAX Capacity Load Tester** (virtual users, QPS, p50/p95/p99 latency histogram, HTTP 429 throttling counter).
  - **Parameterized Paginated Report / SSRS DAX Execution (`@ParamName`)** with typed binding (`int:`, `dec:`, `bool:`, `date:`, `raw:`).
  - **Semantic Model Refresh History Viewer** & **Standalone Offline HTML Audit Report Export** (strictly XSS-escaped, zero external CDN/scripts).
- **Signed Linux Releases:** Added Sigstore / SLSA cryptographic build provenance attestations (`gh attestation verify`) and `SHA256SUMS` for Linux `x64` and `ARM64` releases alongside Azure-signed Windows and macOS Universal builds.

## 0.7.1

### VS Code / Cursor / Antigravity UX Polish
- **Bottom Panel First-Query Fix:** Waits for the bottom `Streamline Results` webview to resolve on the first query instead of opening a duplicate right-hand side tab (and cleanly disposes the side tab when clicking **Dock Bottom**).
- **Dedicated Auto-Focused DAX `Query Plan` Tab:** Clicking the **Query Plan** CodeLens now opens directly to a dedicated top-level **Query Plan** tab displaying both Physical and Logical DAX Query Plans (while **Server Timings** auto-focuses the Server Timings tab).
- **Compact Tab Titles & Scratch Filenames:** Caps webview tab titles (`Benchmark:`, `VertiPaq:`, `All Queries:`, `VPAX:`, `Streamline:`) to 28 characters with ellipsis and shortens generated `.dax`/`.sql` scratch filenames so the `×` close button always stays visible without horizontal scrolling.

## 0.7.0

### Full Pure-Rust DAX Studio Parity
- **Offline `.vpax` Archive Viewer (`Streamline DAX: Open .vpax Archive` & Double-Click):** Open and inspect existing `.vpax` VertiPaq archives completely offline (supports Streamline Studio `DaxModel.json` and classic DAX Studio / Bravo `DaxVpaView.json`) with Tables, Columns, Relationships, Diagnostics, and Measures tabs — plus native `.vpax` / `.dax` OS file associations in Desktop.
- **All Queries Live Multi-Session Trace Monitor (`Streamline DAX: All Queries Live Trace`):** Real-time XMLA `<Subscribe>` trace capturing live Power BI Service, Excel, and XMLA DAX/MDX queries with friendly model-name matching (maps internal Fabric dataset GUIDs cleanly), **Test Ping**, opt-in **Clear cache on start**, Stop/Cancel, Copy Query, and Open in New Tab.
- **Define Measure + All Dependencies & Calculation Groups:** Cycle-safe recursive transitive measure dependency scripting (`Define Measure + All Dependencies`) plus Calculation Groups folder and Calculated Columns / Tables scripting in Object Explorer.
- **Export Data Wizard (Desktop + CLI):** Export 1..N Semantic Model tables with per-table column cherry-picking to **CSV**, **CSV UTF-8 BOM (Excel-safe)**, **Excel (`.xlsx`)**, **Apache Parquet**, or directly into a **SQL Server / Microsoft Fabric Table**.
- **Visual DAX Query Builder (Desktop):** Point-and-click `SUMMARIZECOLUMNS` builder with measures, columns, and typed filters (`DATE()`, `TIME()`, `TREATAS`, `CONTAINSSTRING`).
- **Query Plan, Server Timings & Workspace Polish:** Collapsible Query Plan tree with search & tab-switch state persistence, Export Server Timings (JSON/CSV), `⌘/` DAX comment toggle, `⌘F9` scalar evaluation toast, Duplicate Tab (Connection Only), live Semantic Model dropdown synced with Object Explorer, single-line scrollable query tabs, and fixed `raw_physical`/`raw_logical` Query Plan rendering in the VS Code Results Panel.
- **Windows Power BI Desktop External Tools Registration:** Automatic `StreamlineStudio.pbitool.json` registration in the Windows NSIS installer + standalone PowerShell helper script with `--server` / `--database` auto-attach.
- **Expanded CLI & MCP Parity:** Added `streamline dax import-vpax`, `streamline dax all-queries`, `streamline dax export-data`, and concurrent non-blocking RPC sidecar streaming.

## 0.6.7

### Security & Polish
- **Security Dependency Update:** Upgraded `zip` crate to `>= 9.0.5` (`9.9.0`) in `streamline-dax`, resolving all 6 GitHub Dependabot advisories (`0` open alerts) and eliminating duplicate crate versions.
- **Marketplace Homepage Link:** Updated extension `homepage` URL directly to `https://www.streamlineanalytics.ai/streamline-studio`.
- **Signed Windows Releases:** Full Microsoft Azure Artifact Signing (`SL Analytics Pty Ltd`) across Windows `x64` and `ARM64` installers, Portable ZIPs, CLI/MCP, and VSIX bundles.

## 0.6.6

### Full Pure-Rust Fabric / Power BI Premium XMLA, Live Server Timings & Cross-Platform Updater
- **Full 5-Step Fabric / Power BI Premium XMLA Handshake:** Native pure-Rust `wabi-*` home-cluster routing, `getDatabaseName`, `generateastoken` (`MwcToken`), `clusterResolve`, and PaaS XMLA capability negotiation (`pbidedicated.windows.net/webapi/xmla`) — unlocking byte-level **VertiPaq Analyzer**, **Measure DAX expressions**, **Live Profiler Server Timings (FE / SE / xmSQL / Cache)**, and **`<ClearCache>` Cold/Warm Benchmarks** natively on macOS, Windows, and Linux with zero `.NET` or `ADOMD.NET`.
- **Microsoft Power BI Public Client Entra SSO:** Upgraded Power BI / Fabric browser SSO to Microsoft's first-party Power BI public client with full delegated XMLA scopes, hardened `GET`/`POST` loopback callback, and `Test Connection` SSO trigger before saving.
- **DAX UX & Workspace Polish:** Click any measure in Object Explorer to open its `.dax` script, resizable/maximizable VertiPaq modal, zero-tab empty workspace & `Close All` tabs, scrollable Messages pane, and DAX-aware AI Copilot rewriting.
- **Cross-Platform Update Checker (Desktop + CLI + Extension):** Silent startup update checks + `Streamline: Check for Updates` command, `streamline update [--download]`, and exact OS/arch/Portable ZIP asset selection for macOS Universal, Windows x64/ARM64 (Installer & Portable), and Linux x64/ARM64.

## 0.6.5

### Pure-Rust DAX Studio & Power BI Semantic Model Engine (13th Engine)
- **Native `.dax` Language Support:** Syntax configuration, `.dax` scratch files, DAX-aware IntelliSense (`'Table'`, `[Measure]`), and dedicated `.dax` CodeLens (`Execute`, `Query Plan`, `Server Timings`, `Format DAX`, `Benchmark`).
- **Power BI Pro + Fabric / Premium Smart Routing:** Pro workspaces (`isOnDedicatedCapacity == false`) automatically route to Power BI REST (`executeQueries` + `INFO.VIEW.*()`) with zero XMLA errors; Fabric / Premium / PPU and Local Power BI Desktop unlock full XMLA Server Timings, Query Plans, byte-level VertiPaq metrics, and `<ClearCache>`.
- **VertiPaq Analyzer Webview & `.vpax` Export:** Right-click any Power BI connection or Semantic Model to inspect Tables, Columns, Relationships, RI Violations, and automated bloat diagnostics (`AutoDateTime LocalDateTable_*`, bi-di relationships, high-cardinality columns), copy TSV, or export `.vpax`.
- **Server Timings & Physical / Logical Query Plans:** Dedicated `Server Timings` tab in Results Panel with FE / SE / DirectQuery breakdown, click-to-copy xmSQL, `CALLBACKDATAID` alerts, and Light/Dark theme contrast.
- **4 New Native VS Code Language Model Tools (9 Total):** Added `streamline_dax_vertipaq`, `streamline_dax_server_timings`, `streamline_dax_benchmark`, and `streamline_dax_format` (plus 8 DAX tools in the bundled `streamline mcp` server).
- **Local Power BI Desktop Discovery (Windows):** Auto-discover running `msmdsrv.exe` instances via `Streamline DAX: Discover Local Power BI Desktop Instances` with zero AdomdClient or ODBC.
- **Fabric / SQL Server Entra Token Resilience:** Added JWT `exp` expiry verification and automatic single-retry on SQL Error `18456` so long-running sessions never stall on stale cached Azure CLI or Entra SSO tokens.

## 0.6.4
- Fixed Windows Azure CLI (`az.cmd`) lookup and Entra SSO browser launch escaping (`&` characters in OAuth URLs).
- Added native BYOK AI provider configuration (`Streamline: Configure AI Provider / API Key`) shared via OS Keychain.
- Backed scratch SQL tabs with real `.sql` files in `~/.streamline-studio/queries/` for direct editing by AI coding agents.

## 0.6.0
- Initial 12-engine pure-Rust release with Activity Bar Object Explorer, visual Execution Plans, Table Profiler, ER & View Lineage, Schema/Data Diff, Activity Monitor, XLSX/CSV/Parquet export, and native VS Code Language Model Tools.
