# Streamline Studio Roadmap

## v1.0.0 (Current — Active WIP on Upstream Static Parsing & Live Reports)
- Full-stack End-to-End Lineage from **Source Systems → Notebooks / Pipelines / Procs → Medallion Lakehouses → SQL Views → M / DirectLake → Semantic Models → DAX Measures → Report Pages → Exact Report Visuals & Mini Report Page Wireframe**.
- Unused Measures & Orphan Columns Audit + Offline Interactive HTML Lineage Pack.
- Cross-Platform TMDL & Live XMLA Measure Authoring Lite (macOS, Windows, Linux).
- `streamline ci` PR Impact & Quality Gate + Model Memory & Schema Drift Snapshots.

> **WIP Note:** Static parsing of arbitrary Python/Spark notebooks, dynamic SQL strings, and external pipeline definitions inherently covers ~85–90% of common patterns; `v1.1.0` closes the remaining gap by fusing **runtime catalog lineage** directly on top of static parsing.

## v1.1.0 (Planned — Runtime Catalog Lineage & One-Click Model Entry)
1. **Runtime Catalog & Query-History Lineage Merger (closing the final ~10% of dynamic code):**
   - **Databricks Unity Catalog:** Query `system.access.table_lineage` and `system.access.column_lineage` directly over existing Databricks SQL connections.
   - **Snowflake:** Query `SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY` (`direct_objects_accessed` → `objects_modified`) over existing Snowflake connections.
   - **dbt (All Warehouses):** Auto-ingest compiled `target/manifest.json` (`parent_map` / `child_map`) when attached via `--repo` / local folder.
   - **Google BigQuery:** Integrate Dataplex Data Lineage API (`searchLinks`) using existing Google OAuth credentials.
   - **Microsoft Fabric:** Fuse Fabric Scanner Lineage API (where permitted), Delta transaction log writer metadata (`DESCRIBE HISTORY` / `_delta_log`), and optional Spark OpenLineage JSON events stored in OneLake.
2. **One-Click "Trace From Model" with Auto-Attached SQL Sources:**
   - Right-click any **Semantic Model** in Object Explorer → *Trace Model End-to-End (Upstream + Downstream)* to automatically resolve its DirectLake / Power Query M server & database references against saved Fabric, Databricks, Snowflake, SQL Server, or Postgres connections — no manual `+ Add SQL` step required.
3. **Column-Level End-to-End Lineage Highlighting:**
   - Trace individual columns from warehouse table → SQL view projection → Semantic Model column → DAX measure reference → Report visual field.
