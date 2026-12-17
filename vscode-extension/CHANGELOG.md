# Changelog

All notable changes to the **Streamline Studio** VS Code / Cursor / Antigravity extension.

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
