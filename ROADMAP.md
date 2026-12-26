# Streamline Studio Roadmap

## v1.2.0

Fabric inventory, semantic model actions through Fabric SQL, Copy Job discovery, a Glue database picker for cross-stack traces, database-specific swimlanes and analysis tabs are covered in the [changelog](CHANGELOG.md).

## v1.0.x (Shipped — Full-Stack Lineage, Authoring Lite & CI Gate)
- Full-stack End-to-End Lineage from **Source Systems → Notebooks / Pipelines / Procs → Medallion Lakehouses → SQL Views → M / DirectLake → Semantic Models → DAX Measures → Report Pages → Exact Report Visuals & Mini Report Page Wireframe**.
- Unused Measures & Orphan Columns Audit + Offline Interactive HTML Lineage Pack.
- Cross-Platform TMDL & Live XMLA Measure Authoring Lite (macOS, Windows, Linux).
- `streamline ci` PR Impact & Quality Gate + Model Memory & Schema Drift Snapshots.

> Lineage depends on readable definitions and runtime metadata. Dynamic SQL, generated notebooks and external dependencies can leave unresolved references. Review trace coverage and warnings.

## v1.1.0 (Shipped — Runtime Catalog Lineage, Auto-Attach SQL & Quality Polish)
1. **Runtime Catalog & Query-History Lineage Merger:**
   - **Databricks Unity Catalog:** Query `system.access.table_lineage` and `system.access.column_lineage` directly over existing Databricks SQL connections.
   - **Snowflake:** Query `SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY` (`direct_objects_accessed` → `objects_modified`) over existing Snowflake connections.
   - **dbt (All Warehouses):** Auto-ingest compiled `target/manifest.json` (`parent_map` / `child_map`) when attached via `--repo` / local folder.
   - **Google BigQuery:** Integrate Dataplex Data Lineage API (`searchLinks`) using existing Google OAuth credentials.
   - **Microsoft Fabric:** Fuse Fabric Scanner Lineage API (where permitted), Delta transaction log writer metadata (`DESCRIBE HISTORY` / `_delta_log`), and optional Spark OpenLineage JSON events stored in OneLake.
2. **One-Click "Trace From Model" with Auto-Attached SQL Sources:**
   - Right-click any **Semantic Model** in Object Explorer → *Trace Model End-to-End (Upstream + Downstream)* to automatically resolve its DirectLake / Power Query M server & database references against saved Fabric, Databricks, Snowflake, SQL Server, or Postgres connections — no manual `+ Add SQL` step required.
3. **Column-Level End-to-End Lineage Highlighting:**
   - Trace individual columns from warehouse table → SQL view projection → Semantic Model column → DAX measure reference → Report visual field.
4. **OS Locale & Local Timezone Formatting (Refresh History & Timestamps):**
   - Format UTC timestamps across **Semantic Model Refresh History** (plus Drift Snapshots, Query History, and Live Trace views across Desktop & VS Code/Cursor) using the user's machine timezone and OS date/time locale (`Intl.DateTimeFormat`, e.g., `21/12/2026, 9:20:21 am AEDT`), showing the detected timezone in the column header, raw UTC ISO on hover tooltip, and an optional quick `Local / UTC` toggle.
5. **Inline One-Click SSO Re-Authentication & Retry on Expired Tokens (AWS SSO, Entra ID, Google, Snowflake):**
   - When an attached SQL or Power BI connection hits an expired/missing SSO token (e.g., AWS IAM Identity Center / `aws_profile` SSO, Entra ID Browser SSO, Google OAuth, or Snowflake External Browser) inside E2E Lineage or any query/tool modal, surface a **one-click `Sign In & Retry`** button directly in the warning banner that refreshes the token natively in the browser and automatically re-runs the trace without leaving the modal or dropping to a terminal.
6. **Pointer-Based Drag-and-Drop Reordering for Connection Folders & Connections (Desktop + VS Code/Cursor):**
   - Replace/fix flaky HTML5 `draggable` in macOS WKWebView with smooth pointer-based drag-and-drop so you can drag Object Explorer connection folders into any custom order AND drag-and-drop connection items into, out of, or within folders reliably across macOS, Windows, and Linux — persisted alongside `connections.json` so Desktop, VS Code, and Cursor stay in sync.
