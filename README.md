# Streamline Studio

Native Apple Silicon (macOS) and cross-platform SQL Management Studio for **Microsoft Fabric**, **SQL Server / Azure SQL**, **Amazon Athena**, **Snowflake**, and **Databricks SQL** — built in **pure Rust + Tauri v2 + offline Monaco Editor** with zero ODBC drivers, JVM, or Electron bloat.

Built by [Streamline Analytics](https://www.streamlineanalytics.ai).

## Supported Engines

| Engine | Protocol (Pure Rust) | Authentication | Execution Plans |
| :--- | :--- | :--- | :--- |
| **Microsoft Fabric Lakehouse / DW** | Async TDS 7.4 (`tiberius`) + gateway routing | **Entra ID Browser SSO (MFA)**, Azure CLI (`az login`), Bearer Token | Visual `SHOWPLAN_XML` + Raw XML |
| **SQL Server / Azure SQL** | Async TDS 7.4 (`tiberius`) | **Entra ID Browser SSO (MFA)**, SQL Auth, Azure CLI, Bearer Token | Visual `SHOWPLAN_XML` + Raw XML |
| **Amazon Athena** | Native SigV4 + Glue + S3 CSV / Arrow Parquet `UNLOAD` ([`athena-odbc-rs`](https://github.com/Streamline-Analytics/athena-odbc-rs)) | **Native AWS IAM Identity Center Browser SSO** (App Sandbox ready), `~/.aws` profiles, Access Keys | Visual `EXPLAIN (FORMAT JSON)` (zero-scan) + Raw JSON |
| **Snowflake** | SQL REST API v2 + Session API | **Programmatic Access Token (PAT)**, **External Browser SSO**, OAuth, Password | Visual `EXPLAIN USING JSON` (zero-scan) + Raw JSON |
| **Databricks SQL** | Statement Execution API 2.0 (Unity Catalog) | **Personal Access Token (PAT)**, **Entra ID Browser SSO (MFA)**, Databricks CLI OAuth, Azure CLI | Visual Spark/Photon `EXPLAIN FORMATTED` + Raw Text |

## Key Features

- **SSMS-style Object Explorer:** Hierarchical Databases/Schemas with separate **Tables**, **Views**, **Stored Procedures**, and **Functions** folders, instant search with auto-expand, and column/PK inspection.
- **Right-click Context Actions:** `Select Top 1000 Rows`, `View Definition (CREATE)`, `Script as CREATE OR ALTER`, `Count Rows`, and dialect-aware `Copy Full Name`.
- **Offline Monaco SQL Editor:** Bundled locally (zero CDN calls), **alias-aware column & schema IntelliSense** (`SELECT e.<cols>`), built-in **SQL Formatter** (`⇧⌥F`), **Open/Save `.sql` files** (`⌘O` / `⌘S`), persistent searchable **Query History** (`⌘H`), multi-tab workspace (`⌘T`), `⌘↵` / `F5` run selection or full script, multi-batch `GO [count]` splitting, and query cancellation.
- **Estimated & Actual Execution Plan Viewer:** Unified operator tree across all 5 engines with **Actual Rows & Elapsed Time** (`SET STATISTICS XML ON` / Athena `EXPLAIN ANALYZE`), automatic **Missing Index `CREATE NONCLUSTERED INDEX` recommendations**, cost highlighting, click-and-drag panning, zoom controls, always-visible scrollbars, and Raw XML/JSON/Text toggle.
- **Live Activity Monitor:** Inspect active sessions, running SQL, wait types, blocking locks, and terminate runaway sessions (`KILL SPID`) with optional 5-second auto-refresh.
- **Native Rust Import & Export:** Export any result grid to **Excel (`.xlsx`)**, **CSV**, or **Apache Parquet**; bulk-import CSV/Excel into SQL Server / Fabric via native TDS `bulk_insert` with automatic type inference.
- **Bring-Your-Own-AI SQL Copilot (`⌘K`):** Connect your own **OpenAI**, **Google Gemini**, **Azure OpenAI / Microsoft Foundry** (API Key or Entra ID Browser SSO), or **Local / OpenAI-Compatible** (Ollama, LM Studio, vLLM) model directly from Rust. Schema-aware SQL generation, automatic zero-scan `Est. Plan` dry-run validation & 1-click self-healing on errors, **Explain & Optimize Execution Plans**, and a strict read-only safety gate so write/DDL SQL never auto-runs.
- **Appearance & Preferences (`⌘,`):** Light (default), Dark, and System (Auto) themes synced with Monaco Editor, plus configurable IntelliSense toggle, font size, row caps, word wrap, line numbers, and minimap.

## Security Architecture

- **OS Keychain Secret Storage:** Passwords, PATs, bearer tokens, and per-connection Entra ID refresh tokens are stored exclusively in the OS Keychain (macOS Keychain / Windows Credential Manager) via `keyring` and scrubbed from local `connections.json`.
- **Per-Connection Multi-Tenant Entra ID SSO:** Native OAuth2 Authorization Code + PKCE (`S256`) loopback flow stores separate Keychain refresh tokens per connection, so switching between client tenants never clobbers other sessions.
- **Local-First AI Privacy:** AI requests go directly from your machine to your chosen provider with zero telemetry or proxy servers. AI API keys are stored in the OS Keychain, and only schema metadata (table/column names) is sent — **never query result rows**.
- **Strict Webview CSP:** Offline-only Content Security Policy with zero external script/style/CDN loads.
- **HTTPS & Input Validation:** Enforces HTTPS on cloud API and browser SSO redirect URLs, validates SQL import column types against an allowlist, and escapes identifiers in metadata/DDL queries.

## Build from Source

Prerequisites: [Rust](https://rustup.rs/) (stable) and Node.js 20+.

```bash
npm install
npm run build
npx tauri dev                  # Run in dev mode
npx tauri build --bundles app  # Build native macOS Streamline Studio.app
```

## Testing

```bash
# Rust unit tests & local mock-HTTP integration tests (all 5 engines + Keychain + PKCE)
cargo test --manifest-path src-tauri/Cargo.toml --lib

# TypeScript typecheck
npx tsc --noEmit
```

## Distribution (macOS, Windows, Linux & Mac App Store)

- **GitHub Releases (Universal macOS `.dmg`, Windows x64 `.msi`/`.exe` & ARM64 `.exe`, Linux x64 `.deb`/`.AppImage` & ARM64 `.deb`):** Push a `v*` tag to trigger [`.github/workflows/release.yml`](.github/workflows/release.yml). Add `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, and `APPLE_TEAM_ID` repository secrets to automatically Developer-ID sign and notarize the macOS `.dmg`.
- **Mac App Store (App Sandbox):** All 5 engines support 100% pure-Rust browser SSO / token auth with zero CLI dependencies. Use [`src-tauri/Entitlements.mas.plist`](src-tauri/Entitlements.mas.plist) with your Apple Distribution + Installer certificates and upload via Apple Transporter.

## License

MIT — see [LICENSE](LICENSE).
