# Streamline Studio for VS Code, Cursor, Antigravity & Windsurf

One pure-Rust **SQL & DAX Management Studio** extension covering **13 cloud & local engines** — featuring **End-to-End Cross-Stack Data Lineage**, **Interactive ERD & ER Diagrams (SQL + View Lineage + Mermaid)**, **36-Rule Best Practice Analyzer (BPA)**, **DAX Measure Dependency & Blast-Radius Graphs**, and a clean-room pure-Rust **DAX Studio & VertiPaq Analyzer** for Power BI Pro, Microsoft Fabric / Premium XMLA, and Local Power BI Desktop — with zero ODBC drivers, zero AdomdClient, native Browser SSO, visual Execution Plans, and built-in **AI Language Model Tools + MCP Server**.

## Supported Engines (13 Native Engines — Zero ODBC / Zero AdomdClient)

- **Semantic Models & DAX:** **Power BI Pro**, **Microsoft Fabric / Premium / PPU XMLA**, and **Local Power BI Desktop** (`msmdsrv.exe` TCP/BINXML on Windows)
- **Cloud Warehouses & Lakehouses:** Microsoft Fabric Lakehouse / DW, Amazon Athena, Snowflake, Databricks SQL (Unity Catalog), Google BigQuery, Trino / Starburst, ClickHouse
- **Relational Databases:** SQL Server / Azure SQL, PostgreSQL / Amazon Redshift / Supabase / Neon, MySQL / MariaDB / Aurora
- **Local / Embedded Analytics:** DuckDB / MotherDuck (`.duckdb`, Parquet, CSV, JSON), SQLite

## Built-In Pure-Rust DAX Studio Features

- **Native `.dax` Editor & CodeLens:** `▶ Execute` (`⌘↵` / `F5`), `Query Plan`, `Server Timings`, `Format DAX` (100% offline), and `Benchmark` right at the top of every `.dax` file.
- **Power BI Pro + Fabric Smart Routing:** Power BI Pro workspaces without XMLA endpoints automatically route to Power BI REST (`executeQueries` + `INFO.VIEW.*()`); Fabric / Premium / PPU & Local Power BI Desktop automatically unlock full XMLA traces, byte-level VertiPaq metrics, and `<ClearCache>`.
- **All Queries Live Multi-Session Trace:** Capture live DAX/MDX queries from Power BI Service reports, Excel, and external clients over XMLA with Stop/Cancel, Copy Query, and Open in New Tab.
- **Define Measure + All Dependencies & Calculation Groups:** Right-click any measure to recursively script it with all transitive measure dependencies, and browse/script **Calculation Groups**, Calculated Columns, and Calculated Tables directly from Object Explorer.
- **Server Timings & Query Plans:** Formula Engine (FE) vs. Storage Engine (SE) split, xmSQL scans with `CALLBACKDATAID` warnings, cache hits, and Physical / Logical Query Plans.
- **VertiPaq Analyzer & Offline `.vpax` Viewer:** Right-click any Power BI connection or Semantic Model to inspect Table & Column memory, cardinality, encoding, Relationships, Referential Integrity violations, automated bloat diagnostics (`LocalDateTable_*`, bi-di joins, high-cardinality columns), export `.vpax`, or open existing `.vpax` archives offline (Streamline Studio, DAX Studio, and Bravo).
- **End-to-End Cross-Stack Lineage *(Upstream Notebooks/Pipelines & Live Reports: Active WIP)*:** Trace from **Source Systems & Notebooks / Pipelines / Procs** across all 13 engines → **Bronze / Silver / Gold Lakehouses & Views** → **Power Query M / DirectLake** → **Semantic Models (up to 24 Power BI workspaces / `★ All in Folder`)** → **DAX Measures** → **Report Pages (Visible / Hidden / Drillthrough)** → **Exact Report Visuals & Interactive Mini Report Page Wireframe**, with ALAP medallion swimlanes, Unused Measures Audit, Offline HTML Lineage Pack export, and `▶ Run DAX` / `▶ Preview Top 100`.
- **Cross-Platform Measure Authoring Lite (macOS / Windows / Linux):** Safely edit DAX measure expressions, descriptions, format strings, and display folders across local TMDL or live XMLA with diff preview, automatic 36-rule BPA pre-check, and TMSL deploy.
- **Best Practice Analyzer (36 Rules), PR Impact CI Gate (`streamline ci`) & Drift Snapshots:** Run 36-rule VertiPaq/DAX health audits, visualize measure dependency blast radius, compare before/after `.vpax` diffs & memory/schema drift snapshots, and bulk-connect all Power BI workspaces into Client Folders in one sign-in.
- **Cold / Warm DAX Benchmarks:** Automated Cold (`<ClearCache>`) + Warm runs with Min / Median / P95 / Max latency and average FE / SE timings.

## Core SQL & AI Features

- **Unified Object Explorer** in the Activity Bar across all 13 engines (Tables, Views, Measures, Stored Procedures, Functions, Columns & PKs).
- **Interactive ERD / ER Diagrams & SQL View Lineage:** Right-click any database, table, or view to render interactive pan/zoom **Entity-Relationship Diagrams (ERD)** with auto-inferred PK/FK joins and View-to-Table SQL dependency graphs, plus 1-click Mermaid `erDiagram` and `flowchart LR` export.
- **Visual Results & Execution Plans:** Interactive grid with **XLSX / CSV / Parquet** export plus cost-highlighted Execution Plan trees, Table Profiler, Cross-Engine Schema/Data Diff, and Activity Monitor.
- **Zero-API-Key AI Integration (14 Native LM Tools + MCP Server):** Registers 14 native VS Code Language Model Tools (`streamline_list_connections`, `streamline_list_objects`, `streamline_list_columns`, `streamline_explain_query`, `streamline_execute_query`, `streamline_er_lineage`, `streamline_dax_vertipaq`, `streamline_dax_server_timings`, `streamline_dax_benchmark`, `streamline_dax_format`, `streamline_dax_bpa`, `streamline_dax_measure_lineage`, `streamline_dax_e2e_lineage`, `streamline_ci_gate`) and bundles the `streamline mcp` server so Copilot, Cursor, Antigravity, Claude Code, and Codex work immediately.
- **Real Scratch Files for Coding Agents:** Generated `.sql` and `.dax` tabs are backed by real files in `~/.streamline-studio/queries/` so AI coding agents can edit them directly.
- **Shared Connections & OS Keychain Auth:** Shares saved connections, BYOK AI config, and OS Keychain SSO tokens with Streamline Studio Desktop and CLI.

## License & Trademarks

Source code is licensed under the **Microsoft Public License (Ms-PL)** (see [LICENSE](LICENSE)). The **Streamline Studio** and **Streamline Analytics** names, logos, and icons are **All Rights Reserved** and are not licensed for reuse in forks or modified distributions.
