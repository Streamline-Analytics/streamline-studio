# Third-Party Notices & Open-Source Attributions

Streamline Studio is licensed under the **Microsoft Public License (MS-PL)** — see [LICENSE](./LICENSE).
Streamline Studio logos, brand marks, and product names are protected separately — see [TRADEMARKS.md](./TRADEMARKS.md).

Streamline Studio is built in pure Rust and TypeScript with zero proprietary ODBC, JDBC, or Microsoft AdomdClient drivers. All third-party dependencies use permissive open-source licenses compatible with MS-PL.

---

## 1. Rust Workspace Dependencies

| Crate | License | Purpose |
|---|---|---|
| `arrow-array`, `arrow-cast`, `arrow-schema`, `parquet` (Apache Arrow RS) | Apache-2.0 | Columnar Parquet export & Arrow array serialization |
| `athena-odbc` (`Streamline-Analytics/athena-odbc-rs`) | MIT / Apache-2.0 | Native AWS Athena SigV4 execution & catalog metadata |
| `base64` | MIT / Apache-2.0 | Base64 encoding/decoding (Fabric definitions, OAuth PKCE) |
| `calamine` | MIT | Pure-Rust Excel (`.xlsx` / `.xls` / `.xlsb`) reader |
| `chrono` | MIT / Apache-2.0 | UTC timestamps & SQL/DAX date/time conversions |
| `clap` | MIT / Apache-2.0 | CLI command & argument parser (`streamline`) |
| `csv` | Unlicense / MIT | Streaming CSV reader & writer |
| `dirs` | MIT / Apache-2.0 | OS-native config & cache directory paths |
| `duckdb` (bundled `libduckdb`) | MIT | Embedded analytical SQL engine |
| `futures-util` | MIT / Apache-2.0 | Async stream & combinator utilities |
| `keyring` | MIT / Apache-2.0 | OS-native credential vault (macOS Keychain, Windows Credential Manager, Linux Secret Service) |
| `mysql_async` | MIT / Apache-2.0 | Native async MySQL / MariaDB wire protocol driver |
| `native-tls` | MIT / Apache-2.0 | OS-native TLS transport |
| `once_cell` | MIT / Apache-2.0 | Thread-safe lazy static caches |
| `postgres-native-tls`, `tokio-postgres` | MIT / Apache-2.0 | Native async PostgreSQL & Amazon Redshift wire protocol driver |
| `quick-xml` | MIT | Clean-room XMLA SOAP / TMSL / Query Plan XML parser |
| `reqwest` | MIT / Apache-2.0 | Async HTTP/HTTPS client for REST, OAuth 2.0, Fabric, Databricks, Snowflake, BigQuery, ClickHouse & Trino |
| `rsa`, `sha2` | MIT / Apache-2.0 | JWT RS256 signing (Snowflake Key-Pair, Google Service Account) & AWS SigV4 / PKCE SHA-256 |
| `rusqlite` (bundled SQLite) | MIT (SQLite is Public Domain) | Embedded SQLite engine |
| `russh` | Apache-2.0 | Pure-Rust SSH tunnel forwarding |
| `rust_xlsxwriter` | MIT / Apache-2.0 | Pure-Rust Excel `.xlsx` workbook writer |
| `serde`, `serde_json` | MIT / Apache-2.0 | Serialization & JSON parsing (PBIR, `.pbix` Layout, TMSL, MCP, JSON-RPC) |
| `tauri`, `tauri-build`, `tauri-plugin-dialog` | MIT / Apache-2.0 | Native macOS / Windows / Linux desktop shell |
| `tiberius` | MIT / Apache-2.0 | Pure-Rust TDS protocol driver for SQL Server, Azure SQL & Microsoft Fabric SQL Endpoint |
| `tokio`, `tokio-util` | MIT | Async runtime |
| `url` | MIT / Apache-2.0 | RFC 3986 URL parser & host/scheme validation |
| `uuid` | MIT / Apache-2.0 | UUIDv4 generation |
| `zip` | MIT | Bounded ZIP archive reader/writer for `.vpax` and `.pbix` |

---

## 2. Frontend & VS Code Extension Dependencies

| Package | License | Purpose |
|---|---|---|
| `react`, `react-dom` | MIT | Desktop Studio UI framework |
| `monaco-editor`, `@monaco-editor/react` | MIT | SQL & DAX code editor with syntax highlighting & IntelliSense |
| `lucide-react` | ISC | Crisp vector UI icons |
| `@tauri-apps/api`, `@tauri-apps/plugin-dialog` | MIT / Apache-2.0 | Desktop IPC bridge & native file dialogs |
| `typescript`, `vite`, `@vitejs/plugin-react` | Apache-2.0 / MIT | Build & type-checking toolchain |
| `@types/vscode`, `@types/node` | MIT | VS Code / Cursor / Antigravity extension API types |

---

## 3. Public Open Specifications & Protocol Interoperability

Streamline Studio implements clean-room clients and parsers for the following publicly documented wire protocols, file formats, and REST APIs without bundling any vendor SDKs, proprietary drivers, or third-party product trademarks:

- **Microsoft SQL Server / Fabric TDS** (`MS-TDS`), **XMLA** (`MS-SSAS-T`), **TMSL**, **TMDL** (Tabular Model Definition Language), **PBIP / PBIR** (`definition.pbir`, `pages.json`, `visual.json`), **Power BI REST API**, and **Microsoft Fabric REST API**
- **VPAX** (VertiPaq Analyzer open ZIP/JSON archive format — compatible with community `.vpax` archives)
- **AWS Athena & AWS Glue** (AWS Signature Version 4 HTTPS REST)
- **Databricks SQL Statement Execution & Workspace / Jobs REST API**
- **Snowflake SQL REST API v2** (OAuth, Key-Pair JWT, Password)
- **Google BigQuery REST API v2**
- **PostgreSQL / Redshift**, **MySQL**, **ClickHouse HTTP**, **Trino HTTP**, **DuckDB**, and **SQLite**
- **Model Context Protocol (MCP)** over stdio JSON-RPC 2.0

All third-party product names (Microsoft Power BI, Microsoft Fabric, Databricks, Snowflake, Amazon Athena, AWS Glue, Google BigQuery, PostgreSQL, MySQL, ClickHouse, Trino, DuckDB, SQLite, VS Code, Cursor) are trademarks of their respective owners and are used solely for factual interoperability identification.
