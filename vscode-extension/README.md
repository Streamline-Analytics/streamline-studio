# Streamline Studio for VS Code, Antigravity & Cursor

One pure-Rust SQL extension covering **12 cloud & local database engines** with zero ODBC drivers, native Browser SSO, visual Execution Plans, and built-in **AI Language Model Tools + MCP Server** so your existing AI subscription works off the bat.

## Supported Engines (12 Native Engines)

- **Cloud Warehouses & Lakehouses:** Microsoft Fabric, Amazon Athena, Snowflake, Databricks SQL, Google BigQuery, Trino / Starburst, ClickHouse
- **Relational Databases:** SQL Server / Azure SQL, PostgreSQL / Amazon Redshift / Supabase / Neon, MySQL / MariaDB / Aurora
- **Local / Embedded Analytics:** DuckDB / MotherDuck (`.duckdb`, Parquet, CSV, JSON), SQLite

## Features

- **Unified Object Explorer** in the Activity Bar across all 12 engines (Databases → Tables / Views / Routines → Columns & PKs).
- **SQL CodeLens & Shortcuts:** `▶ Execute` (`⌘↵` / `F5`), `Est. Plan` (zero-scan), `Act. Plan`, and connection switcher right at the top of every `.sql` file.
- **Visual Results & Execution Plans:** Interactive grid with **XLSX / CSV / Parquet** export plus visual cost-highlighted Execution Plan trees.
- **Zero-API-Key AI Integration:** Registers native VS Code Language Model Tools (`streamline_*`) and includes a 1-click **Copy MCP Server Config** command (`streamline mcp`) for Antigravity, Cursor, Codex, and GitHub Copilot.
- **Shared Connections & OS Keychain Auth:** Reads the exact same connections and Keychain SSO tokens as Streamline Studio Desktop.
