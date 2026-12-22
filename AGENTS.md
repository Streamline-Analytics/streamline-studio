# AGENTS.md — Streamline Studio

Machine-readable guide for AI coding agents working in or integrating with `Streamline-Analytics/streamline-studio`.

## Repository Layout (Cargo Workspace + Tauri v2 + VS Code Extension)

```
Cargo.toml                     # Workspace root (members: streamline-dax, streamline-core, streamline-cli, src-tauri)
crates/
  streamline-dax/              # Pure-Rust Power BI / DAX Studio, XMLA/TMDL, VertiPaq, BPA, E2E Lineage & CI Gate
  streamline-core/             # Pure-Rust shared library (zero Tauri deps)
    src/
      models.rs                # EngineKind (13 engines), AuthMode, ConnectionProfile, PlanOperator, QueryResultPayload
      store.rs                 # OS Keychain secrets + Portable Mode (portable.txt / STREAMLINE_DATA_DIR)
      dispatcher.rs            # Unified async 13-engine dispatcher
      powerbi.rs               # Power BI / Fabric Semantic Models, Live Reports, E2E Lineage & Runtime Catalog orchestration
      mssql.rs                 # Microsoft Fabric + SQL Server / Azure SQL (tiberius TDS 7.4)
      athena.rs                # Amazon Athena (SigV4 + Glue + S3 CSV / Arrow Parquet UNLOAD)
      snowflake.rs             # Snowflake SQL REST API v2 + External Browser SSO
      databricks.rs            # Databricks SQL Statement Execution API 2.0
      postgres.rs              # PostgreSQL / Redshift / Supabase / Neon (tokio-postgres + TLS)
      bigquery.rs              # Google BigQuery REST API v2 (dryRun + stage plans)
      duckdb_engine.rs         # Embedded DuckDB + MotherDuck (bundled libduckdb)
      mysql.rs                 # MySQL / MariaDB / Aurora (mysql_async + TLS)
      clickhouse.rs            # ClickHouse HTTP JSONCompact API
      trino.rs                 # Trino / Starburst /v1/statement REST API
      sqlite.rs                # Embedded SQLite 3 (bundled rusqlite)
      entra_sso.rs             # Per-connection Entra ID OAuth2 + PKCE (S256)
      aws_sso.rs               # Native AWS IAM Identity Center OIDC Browser SSO
      google_sso.rs            # Google OAuth2 PKCE + Service Account RS256 JWT + gcloud CLI
      io_transfer.rs           # Native CSV / XLSX / Apache Parquet export & import
      ai.rs                    # BYOK AI SQL Copilot + is_read_only_sql safety classifier
  streamline-cli/              # Standalone `streamline` binary (CLI, MCP server, VS Code RPC sidecar)
    src/main.rs
src-tauri/                     # Thin Tauri v2 desktop wrapper (single [[bin]] streamline-studio)
src/                           # Offline React + Monaco Desktop UI (Light mode default)
vscode-extension/              # VS Code / Cursor / Antigravity extension (.vsix + LM Tools + MCP)
docs/AGENT-REFERENCE.md        # Full machine-readable CLI, MCP, and extension specification
.github/workflows/
  ci.yml                       # Cross-platform build & test (macOS, Windows, Linux)
  release.yml                  # 5-runner release: Desktop + Windows Portable ZIP + CLI + 6x VSIX + Marketplace/Open VSX
```

## Verification Commands

```bash
# Rust unit, mock-HTTP & embedded DuckDB/SQLite tests (all 13 engines + CLI/MCP)
cargo test --workspace

# Desktop UI typecheck & production bundle
npx tsc --noEmit && npm run build

# VS Code extension build
cd vscode-extension && npm install && npm run build

# Release CLI binary
cargo build --release -p streamline-cli

# Native macOS Desktop .app
npx tauri build --bundles app
```

## Hard Constraints & Invariants

1. **Zero secrets in files or git:** Passwords, PATs, Service Account JSON keys, AI keys, and OAuth refresh tokens MUST be stored via `store::store_secret` (OS Keychain) and scrubbed before writing JSON.
2. **Read-only safety gate:** `ai::is_read_only_sql` MUST gate default `streamline query`, `streamline mcp`, VS Code `streamline_execute_query`, and AI auto-dry-run. Write/DDL SQL never auto-executes without explicit approval (`--allow-write` or `--mode view|ddl`).
3. **Metadata-only AI:** Never send query result rows to any AI provider.
4. **Single binary in `src-tauri/Cargo.toml`:** Keep `streamline-studio` as the sole `[[bin]]` in `src-tauri` so Tauri's `universal-apple-darwin` lipo bundler succeeds. Keep CLI/MCP in `crates/streamline-cli`.
5. **Light & Dark CSS parity:** Use CSS custom properties (`var(--text-primary)`, etc.) in `src/styles.css` — never hardcoded dark-only hex colors.
6. **Zero client/private data in public repo:** Never commit client endpoints, tenant IDs, account IDs, or credentials.

## Using `streamline` as an AI Agent

See [docs/AGENT-REFERENCE.md](docs/AGENT-REFERENCE.md) for full CLI flags, MCP JSON-RPC 2.0 tool schemas, and VS Code Language Model Tool names.
