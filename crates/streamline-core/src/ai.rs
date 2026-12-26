//! Pure-Rust Bring-Your-Own-AI SQL Copilot engine (direct HTTPS, zero proxy, OS Keychain secrets).
//! Supports OpenAI, Google Gemini, Azure OpenAI / Foundry (API Key or Entra ID Browser SSO),
//! and any Local / Self-Hosted OpenAI-compatible server (Ollama, LM Studio, vLLM, llama.cpp).

use crate::{entra_sso, store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

pub const SCOPE_AZURE_AI: &str = "https://cognitiveservices.azure.com/.default offline_access";
pub const TAG_AZURE_AI: &str = "entra_refresh_ai";
const AI_KEYCHAIN_ID: &str = "__streamline_ai__";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    Openai,
    Gemini,
    AzureOpenai,
    OpenaiCompatible,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiConfig {
    pub provider: AiProviderKind,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub tenant_id: String,
    #[serde(default)]
    pub use_entra_sso: bool,
    #[serde(default = "default_true")]
    pub auto_dry_run: bool,
}

fn default_true() -> bool {
    true
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            provider: AiProviderKind::Openai,
            endpoint: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            api_key: String::new(),
            tenant_id: String::new(),
            use_entra_sso: false,
            auto_dry_run: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiChatTurn {
    pub role: String, // "user" | "assistant"
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSqlRequest {
    pub prompt: String,
    pub engine: String,
    pub database: String,
    #[serde(default)]
    pub current_sql: String,
    #[serde(default)]
    pub schema_context: String,
    #[serde(default)]
    pub error_feedback: String,
    #[serde(default)]
    pub plan_summary: String,
    #[serde(default)]
    pub history: Vec<AiChatTurn>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSqlResponse {
    pub explanation: String,
    pub sql: Option<String>,
    pub is_read_only: bool,
    pub model_used: String,
}

fn config_path() -> PathBuf {
    store::data_dir().join("ai_config.json")
}

pub fn load_config() -> Result<AiConfig, String> {
    let path = config_path();
    let mut cfg: AiConfig = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if cfg.api_key.is_empty() {
        if let Some(k) = store::try_load_secret(AI_KEYCHAIN_ID, "api_key")? {
            cfg.api_key = k;
        }
    }
    Ok(cfg)
}

pub fn save_config(cfg: &AiConfig) -> Result<(), String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating AI config dir: {}", e))?;
    }
    store::store_secret(AI_KEYCHAIN_ID, "api_key", cfg.api_key.trim())?;
    let mut scrubbed = cfg.clone();
    scrubbed.api_key = String::new();
    let json = serde_json::to_string_pretty(&scrubbed)
        .map_err(|e| format!("Failed serializing AI config: {}", e))?;
    std::fs::write(&path, json).map_err(|e| format!("Failed writing ai_config.json: {}", e))
}

fn is_private_or_loopback_host(host: &str) -> bool {
    if host == "localhost" || host == "127.0.0.1" || host == "::1" || host.ends_with(".local") {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback() || ip.is_private();
    }
    false
}

fn validate_endpoint_url(raw: &str, allow_private_http: bool) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = url::Url::parse(trimmed)
        .map_err(|e| format!("Invalid AI endpoint URL '{}': {}", raw, e))?;
    match parsed.scheme() {
        "https" => Ok(trimmed.to_string()),
        "http" if allow_private_http => {
            let host = parsed.host_str().unwrap_or("");
            if is_private_or_loopback_host(host) {
                Ok(trimmed.to_string())
            } else {
                Err("Plaintext HTTP is only permitted for localhost or private LAN endpoints.".into())
            }
        }
        _ => Err("AI endpoint URL must use HTTPS.".into()),
    }
}

/// Skip leading whitespace, `-- ...` line comments, and `/* ... */` block comments so
/// query classifiers recognize `-- report\nSELECT ...` as a row-returning SELECT (M23).
pub fn strip_leading_sql_comments(mut sql: &str) -> &str {
    loop {
        sql = sql.trim_start();
        if let Some(rest) = sql.strip_prefix("--") {
            sql = match rest.find('\n') {
                Some(nl) => &rest[nl + 1..],
                None => "",
            };
            continue;
        }
        if let Some(rest) = sql.strip_prefix("/*") {
            sql = match rest.find("*/") {
                Some(end) => &rest[end + 2..],
                None => "",
            };
            continue;
        }
        return sql;
    }
}

/// Returns true if `sql` contains more than one non-empty SQL statement separated by top-level
/// semicolons outside single/double quotes, line/block comments, and PostgreSQL dollar-quoted strings (M23).
pub fn has_multiple_sql_statements(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut i = 0usize;
    let mut stmt_count = 0usize;
    let mut cur_has_token = false;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comment --
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment /* ... */
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        // Single-quoted, double-quoted, or backtick-quoted string/ident (M23)
        if b == b'\'' || b == b'"' || b == b'`' {
            cur_has_token = true;
            let q = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == q {
                    if i + 1 < bytes.len() && bytes[i + 1] == q {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Bracket-quoted identifier `[north;south]` (SQLite / T-SQL, with `]]` escape — M23)
        if b == b'[' {
            cur_has_token = true;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b']' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b']' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // PostgreSQL dollar-quoted string $tag$...$tag$
        if b == b'$' {
            let mut end_tag = i + 1;
            while end_tag < bytes.len()
                && (bytes[end_tag].is_ascii_alphanumeric() || bytes[end_tag] == b'_')
            {
                end_tag += 1;
            }
            if end_tag < bytes.len() && bytes[end_tag] == b'$' {
                cur_has_token = true;
                let tag = &bytes[i..=end_tag];
                i = end_tag + 1;
                while i + tag.len() <= bytes.len() {
                    if &bytes[i..i + tag.len()] == tag {
                        i += tag.len();
                        break;
                    }
                    i += 1;
                }
                continue;
            }
        }
        if b == b';' {
            if cur_has_token {
                stmt_count += 1;
                if stmt_count > 1 {
                    return true;
                }
                cur_has_token = false;
            }
            i += 1;
            continue;
        }
        if !b.is_ascii_whitespace() {
            cur_has_token = true;
        }
        i += 1;
    }
    if cur_has_token {
        stmt_count += 1;
    }
    stmt_count > 1
}

fn preceded_by_as_keyword(prefix: &str) -> bool {
    if !prefix.ends_with(|c: char| c.is_ascii_whitespace()) {
        return false;
    }
    let trimmed = prefix.trim_end_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.len() < 2 {
        return false;
    }
    let split_at = trimmed.len() - 2;
    if !trimmed.is_char_boundary(split_at) || !trimmed[split_at..].eq_ignore_ascii_case("AS") {
        return false;
    }
    trimmed[..split_at]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_whitespace() || matches!(c, ')' | '\'' | '"' | ']' | '`'))
}

fn is_valid_simple_alias_after_close(next: Option<char>, next2: Option<char>) -> bool {
    match next {
        None => true,
        Some(c) if c.is_ascii_whitespace() || matches!(c, ',' | ';' | ')') => true,
        Some('-') if next2 == Some('-') => true,
        Some('/') if next2 == Some('*') => true,
        _ => false,
    }
}

/// Validates a simple bracketed `[...]` or backtick-quoted `` `...` `` identifier after `AS`
/// that contains one or more semicolons (M23).
/// Rejects ambiguous/non-simple forms (nested/escaped delimiters, quotes, comments,
/// whitespace, newlines, punctuation/operators, empty segments, or statement/control keywords).
fn is_simple_as_alias_with_semicolon(inner: &[char], open: char, close: char) -> bool {
    if inner.is_empty() || !inner.contains(&';') {
        return false;
    }
    if inner.iter().any(|&c| {
        c == open
            || c == close
            || !(c.is_alphanumeric() || matches!(c, '_' | '-' | ';'))
    }) {
        return false;
    }
    if inner.windows(2).any(|w| w == ['-', '-']) {
        return false;
    }

    const AMBIGUOUS_ALIAS_KEYWORDS: &[&str] = &[
        "SELECT", "WITH", "EXPLAIN", "SHOW", "DESCRIBE", "DESC", "EVALUATE", "DEFINE",
        "BEGIN", "COMMIT", "ROLLBACK", "START", "SAVEPOINT", "RELEASE",
        "CHECKPOINT", "ANALYZE", "RESET", "DISCARD", "PREPARE", "DEALLOCATE",
        "LISTEN", "NOTIFY", "LOCK", "UNLOCK", "FLUSH", "OPTIMIZE", "RENAME", "CLUSTER", "GO",
    ];

    let mut seg = String::new();
    for &c in inner.iter().chain(std::iter::once(&';')) {
        if c == ';' {
            if seg.is_empty() || !seg.chars().any(|ch| ch.is_alphanumeric() || ch == '_') {
                return false;
            }
            let up = seg.to_ascii_uppercase();
            if AMBIGUOUS_ALIAS_KEYWORDS.contains(&up.as_str()) {
                return false;
            }
            seg.clear();
        } else {
            seg.push(c);
        }
    }
    true
}

/// Strips comments and single-quoted string literals and splits top-level `;`-separated statements
/// for `is_read_only_sql`. Only a validated simple `[...]` or `` `...` `` alias immediately after `AS`
/// may retain an internal `;` without splitting — and its identifier tokens remain visible to the
/// `FORBIDDEN` keyword gate (never hidden). Ambiguous `AS [...]` / ``AS `...` `` forms fail closed.
fn split_read_only_statements(sql: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = sql.chars().collect();
    let mut statements: Vec<String> = Vec::new();
    let mut cur = String::with_capacity(sql.len());
    let mut i = 0usize;

    while i < chars.len() {
        if chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            cur.push(' ');
            continue;
        }
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            cur.push(' ');
            continue;
        }
        if chars[i] == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            cur.push_str(" '' ");
            continue;
        }
        if matches!(chars[i], '[' | '`') && preceded_by_as_keyword(&cur) {
            let open = chars[i];
            let close = if open == '[' { ']' } else { '`' };
            let mut end_idx: Option<usize> = None;
            let mut j = i + 1;
            while j < chars.len() {
                if chars[j] == '\n' || chars[j] == '\r' {
                    break;
                }
                if chars[j] == close {
                    end_idx = Some(j);
                    break;
                }
                j += 1;
            }
            match end_idx {
                Some(end) => {
                    let inner = &chars[i + 1..end];
                    let has_smuggled_syntax = inner.contains(&'\'')
                        || inner.windows(2).any(|w| w == ['-', '-'] || w == ['/', '*']);
                    if has_smuggled_syntax {
                        return None;
                    }
                    if inner.contains(&';') {
                        let next = chars.get(end + 1).copied();
                        let next2 = chars.get(end + 2).copied();
                        if !is_simple_as_alias_with_semicolon(inner, open, close)
                            || !is_valid_simple_alias_after_close(next, next2)
                        {
                            return None;
                        }
                        // Preserve every identifier token for FORBIDDEN keyword checks; only neutralize
                        // internal `;` inside this validated simple alias so it does not split statements.
                        cur.push(open);
                        for &ch in inner {
                            cur.push(if ch == ';' { ' ' } else { ch });
                        }
                        cur.push(close);
                        i = end + 1;
                        continue;
                    }
                }
                None => {
                    if chars[i + 1..].contains(&';') {
                        return None;
                    }
                }
            }
        }
        if chars[i] == ';' {
            let trimmed = cur.trim();
            if !trimmed.is_empty() {
                statements.push(trimmed.to_string());
            }
            cur.clear();
            i += 1;
            continue;
        }
        cur.push(chars[i]);
        i += 1;
    }

    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        statements.push(trimmed.to_string());
    }
    Some(statements)
}

/// Strictly classifies whether a SQL script is read-only (safe for auto dry-run / read-only execution).
/// Strips comments and single-quoted string literals before checking tokens.
/// Allows semicolon-separated multi-SELECT batches only when EVERY statement individually passes
/// the read-only allowlist and forbidden-keyword checks (up to 20 statements; standalone GO blocked).
pub fn is_read_only_sql(sql: &str) -> bool {
    let Some(statements) = split_read_only_statements(sql) else {
        return false;
    };
    if statements.is_empty() || statements.len() > 20 {
        return false;
    }

    // Reject standalone T-SQL GO batch separators (UTF-8 safe — H17)
    if statements.iter().any(|stmt| {
        stmt.lines().any(|line| {
            let t = line.trim();
            t.eq_ignore_ascii_case("GO")
                || (t.as_bytes().get(..2).is_some_and(|b| b.eq_ignore_ascii_case(b"GO"))
                    && t.as_bytes().get(2).is_some_and(|b| b.is_ascii_whitespace())
                    && t[3..].trim().chars().all(|c| c.is_ascii_digit()))
        })
    }) {
        return false;
    }

    const FORBIDDEN: &[&str] = &[
        "INSERT", "UPDATE", "DELETE", "MERGE", "DROP", "ALTER", "CREATE", "TRUNCATE",
        "EXEC", "EXECUTE", "KILL", "GRANT", "REVOKE", "COPY", "UNLOAD", "PUT", "CALL",
        "INTO", "ATTACH", "DETACH", "EXPORT", "IMPORT", "LOAD", "INSTALL", "REPLACE",
        "VACUUM", "REINDEX", "DO", "PRAGMA",
        "SET", "USE", "DBCC", "SHUTDOWN", "RECONFIGURE", "BACKUP", "RESTORE",
        "OPENROWSET", "BULK", "WAITFOR",
    ];

    for stmt in &statements {
        // Tokenize with byte offsets so we can distinguish scalar function calls like `REPLACE(...)`
        // from write/DDL keywords like `REPLACE INTO` or `CREATE OR REPLACE`.
        let bytes = stmt.as_bytes();
        let mut tokens: Vec<(String, usize)> = Vec::new();
        let mut idx = 0usize;
        while idx < bytes.len() {
            if bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_' {
                let start = idx;
                while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
                    idx += 1;
                }
                tokens.push((stmt[start..idx].to_ascii_uppercase(), idx));
            } else {
                idx += 1;
            }
        }

        let Some((first, _)) = tokens.first() else {
            return false;
        };
        if !matches!(
            first.as_str(),
            "SELECT" | "WITH" | "EXPLAIN" | "SHOW" | "DESCRIBE" | "DESC" | "EVALUATE" | "DEFINE"
        ) {
            return false;
        }
        // Block `EXPLAIN ANALYZE` / `EXPLAIN (ANALYZE ...)` since ANALYZE executes the query
        if first == "EXPLAIN" && tokens.iter().any(|(t, _)| t == "ANALYZE") {
            return false;
        }
        for (tok, end_pos) in &tokens {
            if tok == "REPLACE" {
                let next_non_ws = stmt[*end_pos..].as_bytes().iter().find(|b| !b.is_ascii_whitespace());
                if next_non_ws == Some(&b'(') {
                    continue;
                }
                return false;
            }
            if FORBIDDEN.contains(&tok.as_str()) {
                return false;
            }
        }
    }
    true
}

pub fn strip_comments_and_strings(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            out.push(' ');
            continue;
        }
        if chars[i] == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            out.push_str(" '' ");
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Extract the first ```sql ... ``` (or generic ``` ... ```) code block and clean explanation text.
pub fn extract_sql_block(text: &str) -> (String, Option<String>) {
    let lower = text.to_ascii_lowercase();
    let start_marker = lower
        .find("```sql")
        .or_else(|| lower.find("```tsql"))
        .or_else(|| lower.find("```dax"))
        .or_else(|| text.find("```"));

    let Some(start) = start_marker else {
        return (text.trim().to_string(), None);
    };

    let after_fence = &text[start..];
    let Some(first_nl) = after_fence.find('\n') else {
        return (text.trim().to_string(), None);
    };
    let code_start = start + first_nl + 1;
    let Some(rel_end) = text[code_start..].find("```") else {
        return (text.trim().to_string(), None);
    };
    let code = text[code_start..code_start + rel_end].trim().to_string();
    let before = text[..start].trim();
    let after = text[code_start + rel_end + 3..].trim();
    let explanation = match (before.is_empty(), after.is_empty()) {
        (true, true) => "Generated SQL query.".to_string(),
        (false, true) => before.to_string(),
        (true, false) => after.to_string(),
        (false, false) => format!("{}\n\n{}", before, after),
    };
    (explanation, if code.is_empty() { None } else { Some(code) })
}

fn dialect_guide(engine: &str) -> &'static str {
    match engine {
        "fabric" | "sql_server" => {
            "T-SQL (Microsoft SQL Server / Microsoft Fabric). Use TOP N (not LIMIT), [schema].[table] quoting, GETDATE()/DATEADD, and ISNULL/COALESCE."
        }
        "power_bi" => {
            "DAX (Power BI / Microsoft Fabric Semantic Models). Always return a valid EVALUATE query (with optional DEFINE MEASURE / VAR blocks), use 'Table'[Column] and [Measure] syntax, SUMMARIZECOLUMNS/TOPN/CALCULATE, and avoid unnecessary CALLBACKDATAID patterns."
        }
        "athena" => {
            "Trino / Presto SQL (Amazon Athena). Use LIMIT N (not TOP), \"database\".\"table\" double-quote identifiers, DATE_ADD/CURRENT_DATE, and Trino functions."
        }
        "snowflake" => {
            "Snowflake SQL. Use LIMIT N, \"DB\".\"SCHEMA\".\"TABLE\" identifiers, DATEADD/CURRENT_DATE(), QUALIFY, and Snowflake functions."
        }
        "databricks" => {
            "Databricks Spark SQL. Use LIMIT N, `catalog`.`schema`.`table` backtick identifiers, DATE_SUB/CURRENT_DATE(), and Spark SQL functions."
        }
        "postgres" => {
            "PostgreSQL / Amazon Redshift SQL. Use LIMIT N, \"schema\".\"table\" double-quote identifiers, ILIKE, DATE_TRUNC, and ::type casts."
        }
        "bigquery" => {
            "Google BigQuery Standard SQL. Use LIMIT N, `project.dataset.table` backtick identifiers, SAFE_CAST, DATE_TRUNC, QUALIFY, and STRUCT/ARRAY syntax."
        }
        "duckdb" => {
            "DuckDB SQL. Use LIMIT N, \"schema\".\"table\", QUALIFY, EXCLUDE, COLUMNS(*), and read_parquet()/read_csv() table functions."
        }
        "mysql" => {
            "MySQL / MariaDB SQL. Use LIMIT N, `database`.`table` backtick identifiers, DATE_FORMAT, and IFNULL/COALESCE."
        }
        "clickhouse" => {
            "ClickHouse SQL. Use LIMIT N, `database`.`table` backtick identifiers, toStartOfMonth/toDate, argMax, and MergeTree idioms."
        }
        "trino" => {
            "Trino / Starburst SQL. Use LIMIT N, \"catalog\".\"schema\".\"table\" double-quote identifiers, DATE_TRUNC, and TRY_CAST."
        }
        "sqlite" => {
            "SQLite SQL. Use LIMIT N, \"table\" double-quote identifiers, strftime, and COALESCE."
        }
        _ => "Standard ANSI SQL.",
    }
}

fn build_system_prompt(req: &AiSqlRequest) -> String {
    let mut sys = if req.engine == "power_bi" {
        format!(
            "You are Streamline Studio's expert Power BI & DAX Performance Engineer.\n\
             Target Engine: power_bi ({})\n\
             Active Semantic Model: {}\n\n\
             Rules:\n\
             1. Write accurate, production-ready DAX strictly matching Power BI / Analysis Services Tabular semantics.\n\
             2. Use ONLY tables, columns, and measures present in the provided semantic model metadata (never invent names).\n\
             3. Put the final runnable DAX inside a single ```dax ... ``` fenced block (always ending with a valid EVALUATE statement; include DEFINE MEASURE / VAR blocks when rewriting measures).\n\
             4. When Server Timings or Query Plans are provided, diagnose Formula Engine (FE) vs Storage Engine (SE) bottlenecks and eliminate CALLBACKDATAID (e.g., replace FILTER(Table, ...) with column filters, cache repeated expressions in VAR, avoid row-level IF/SWITCH iterators, use DIVIDE and SUMMARIZECOLUMNS).\n\
             5. Keep explanations concise (1-4 bullet points or short sentences) and use sensible row limits like TOPN(1000, ...) for table previews.",
            dialect_guide(&req.engine),
            if req.database.is_empty() { "(default)" } else { &req.database }
        )
    } else {
        format!(
            "You are Streamline Studio's expert SQL assistant.\n\
             Target Engine: {} ({})\n\
             Active Database/Schema: {}\n\n\
             Rules:\n\
             1. Write accurate, production-ready SQL strictly matching the target dialect.\n\
             2. Use ONLY tables, views, and columns present in the provided schema metadata (never invent column names).\n\
             3. Put the final runnable SQL inside a single ```sql ... ``` fenced block.\n\
             4. Keep explanations concise (1-4 bullet points or short sentences).\n\
             5. Prefer safe read-only SELECT queries with sensible row limits (TOP 1000 / LIMIT 1000) unless the user explicitly requests DDL/DML.",
            req.engine,
            dialect_guide(&req.engine),
            if req.database.is_empty() { "(default)" } else { &req.database }
        )
    };

    if !req.schema_context.trim().is_empty() {
        let truncated = if req.schema_context.len() > 14_000 {
            let mut end = 14_000;
            while end > 0 && !req.schema_context.is_char_boundary(end) {
                end -= 1;
            }
            &req.schema_context[..end]
        } else {
            &req.schema_context
        };
        sys.push_str(if req.engine == "power_bi" {
            "\n\nAvailable Semantic Model Metadata (tables, measures & known columns — NO row data):\n"
        } else {
            "\n\nAvailable Schema Metadata (tables, views & known columns — NO row data):\n"
        });
        sys.push_str(truncated);
    }
    sys
}

fn build_user_prompt(req: &AiSqlRequest) -> String {
    let is_dax = req.engine == "power_bi";
    let mut msg = req.prompt.trim().to_string();
    if !req.current_sql.trim().is_empty() {
        if is_dax {
            msg.push_str("\n\nCurrent DAX in editor:\n```dax\n");
        } else {
            msg.push_str("\n\nCurrent SQL in editor:\n```sql\n");
        }
        msg.push_str(req.current_sql.trim());
        msg.push_str("\n```");
    }
    if !req.error_feedback.trim().is_empty() {
        msg.push_str(if is_dax {
            "\n\nDAX / Engine Error to Fix:\n"
        } else {
            "\n\nDatabase Error to Fix:\n"
        });
        msg.push_str(req.error_feedback.trim());
    }
    if !req.plan_summary.trim().is_empty() {
        let mut cap = req.plan_summary.len().min(8000);
        while cap > 0 && !req.plan_summary.is_char_boundary(cap) {
            cap -= 1;
        }
        msg.push_str(if is_dax {
            "\n\nDAX Server Timings & Query Plan Telemetry:\n"
        } else {
            "\n\nExecution Plan Summary:\n"
        });
        msg.push_str(&req.plan_summary[..cap]);
    }
    msg
}

async fn call_openai_compatible(
    url: &str,
    model: &str,
    auth_header: (&str, String),
    system_prompt: &str,
    history: &[AiChatTurn],
    user_prompt: &str,
) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
    for turn in history.iter().rev().take(6).rev() {
        messages.push(json!({ "role": turn.role, "content": turn.content }));
    }
    messages.push(json!({ "role": "user", "content": user_prompt }));

    let mut body = json!({
        "messages": messages,
        "temperature": 0.1
    });
    if !model.trim().is_empty() {
        body["model"] = json!(model.trim());
    }

    let mut req = client.post(url).json(&body);
    if !auth_header.1.is_empty() {
        req = req.header(auth_header.0, auth_header.1);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("AI request failed: {}", e))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid AI response JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        let msg = val
            .pointer("/error/message")
            .or_else(|| val.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("AI provider returned an error");
        return Err(format!("AI HTTP {}: {}", status.as_u16(), msg));
    }

    val.pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "AI response missing choices[0].message.content".to_string())
}

async fn call_gemini(
    base_url: &str,
    model: &str,
    api_key: &str,
    system_prompt: &str,
    history: &[AiChatTurn],
    user_prompt: &str,
) -> Result<String, String> {
    if api_key.trim().is_empty() {
        return Err("Google Gemini API key is required (Settings -> AI Provider).".into());
    }
    let mdl = if model.trim().is_empty() {
        "gemini-2.5-flash"
    } else {
        model.trim()
    };
    let endpoint = format!(
        "{}/v1beta/models/{}:generateContent",
        base_url.trim_end_matches('/'),
        mdl
    );

    let mut contents: Vec<Value> = Vec::new();
    for turn in history.iter().rev().take(6).rev() {
        let role = if turn.role == "assistant" { "model" } else { "user" };
        contents.push(json!({ "role": role, "parts": [{ "text": turn.content }] }));
    }
    contents.push(json!({ "role": "user", "parts": [{ "text": user_prompt }] }));

    let body = json!({
        "systemInstruction": { "parts": [{ "text": system_prompt }] },
        "contents": contents,
        "generationConfig": { "temperature": 0.1 }
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let resp = client
        .post(&endpoint)
        .header("x-goog-api-key", api_key.trim())
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Gemini request failed: {}", e))?;
    let status = resp.status();
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid Gemini JSON (HTTP {}): {}", status, e))?;

    if !status.is_success() {
        let msg = val
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("Gemini API error");
        return Err(format!("Gemini HTTP {}: {}", status.as_u16(), msg));
    }

    val.pointer("/candidates/0/content/parts/0/text")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "Gemini response missing text candidate".to_string())
}

async fn invoke_provider(
    cfg: &AiConfig,
    system_prompt: &str,
    history: &[AiChatTurn],
    user_prompt: &str,
) -> Result<(String, String), String> {
    match cfg.provider {
        AiProviderKind::Openai => {
            if cfg.api_key.trim().is_empty() {
                return Err("OpenAI API key is empty. Configure it in Settings -> AI Provider.".into());
            }
            let base = if cfg.endpoint.trim().is_empty() {
                "https://api.openai.com/v1".to_string()
            } else {
                validate_endpoint_url(&cfg.endpoint, false)?
            };
            let model = if cfg.model.trim().is_empty() {
                "gpt-4o".to_string()
            } else {
                cfg.model.trim().to_string()
            };
            let url = format!("{}/chat/completions", base);
            let txt = call_openai_compatible(
                &url,
                &model,
                ("Authorization", format!("Bearer {}", cfg.api_key.trim())),
                system_prompt,
                history,
                user_prompt,
            )
            .await?;
            Ok((txt, model))
        }
        AiProviderKind::Gemini => {
            let base = if cfg.endpoint.trim().is_empty() {
                "https://generativelanguage.googleapis.com".to_string()
            } else {
                validate_endpoint_url(&cfg.endpoint, false)?
            };
            let model = if cfg.model.trim().is_empty() {
                "gemini-2.5-flash".to_string()
            } else {
                cfg.model.trim().to_string()
            };
            let txt = call_gemini(&base, &model, &cfg.api_key, system_prompt, history, user_prompt).await?;
            Ok((txt, model))
        }
        AiProviderKind::AzureOpenai => {
            let base = validate_endpoint_url(&cfg.endpoint, false)?;
            let deployment = cfg.model.trim();
            if deployment.is_empty() {
                return Err("Azure OpenAI Deployment Name is required.".into());
            }
            let url = format!(
                "{}/openai/deployments/{}/chat/completions?api-version=2024-10-21",
                base, deployment
            );
            let auth = if cfg.use_entra_sso {
                let parsed_az = url::Url::parse(&base)
                    .map_err(|e| format!("Invalid Azure OpenAI endpoint: {}", e))?;
                let az_host = parsed_az.host_str().unwrap_or("").to_ascii_lowercase();
                let az_trusted = az_host.ends_with(".openai.azure.com")
                    || az_host.ends_with(".cognitiveservices.azure.com")
                    || az_host.ends_with(".services.ai.azure.com");
                if !az_trusted {
                    return Err(format!(
                        "Refused sending Azure Entra ID token to non-Azure host '{}'. Allowed: *.openai.azure.com, *.cognitiveservices.azure.com, *.services.ai.azure.com.",
                        az_host
                    ));
                }
                let tok = entra_sso::get_access_token(
                    AI_KEYCHAIN_ID,
                    &cfg.tenant_id,
                    "",
                    SCOPE_AZURE_AI,
                    TAG_AZURE_AI,
                )
                .await?;
                ("Authorization", format!("Bearer {}", tok))
            } else {
                if cfg.api_key.trim().is_empty() {
                    return Err("Azure OpenAI API key is empty (or enable Entra ID Browser SSO).".into());
                }
                ("api-key", cfg.api_key.trim().to_string())
            };
            let txt = call_openai_compatible(&url, "", auth, system_prompt, history, user_prompt).await?;
            Ok((txt, deployment.to_string()))
        }
        AiProviderKind::OpenaiCompatible => {
            let base = validate_endpoint_url(&cfg.endpoint, true)?;
            let url = if base.ends_with("/chat/completions") {
                base
            } else {
                format!("{}/chat/completions", base)
            };
            let model = cfg.model.trim().to_string();
            let auth = if cfg.api_key.trim().is_empty() {
                ("Authorization", String::new())
            } else {
                ("Authorization", format!("Bearer {}", cfg.api_key.trim()))
            };
            let txt = call_openai_compatible(&url, &model, auth, system_prompt, history, user_prompt).await?;
            Ok((txt, if model.is_empty() { "local".into() } else { model }))
        }
    }
}

pub async fn generate_sql(cfg: &AiConfig, req: &AiSqlRequest) -> Result<AiSqlResponse, String> {
    let sys = build_system_prompt(req);
    let user = build_user_prompt(req);
    let (raw, model_used) = invoke_provider(cfg, &sys, &req.history, &user).await?;
    let (explanation, sql) = extract_sql_block(&raw);
    let is_ro = match sql.as_deref() {
        Some(q) if req.engine == "power_bi" => {
            streamline_dax::safety::validate_read_only_dax(q).is_ok()
        }
        Some(q) => is_read_only_sql(q),
        None => true,
    };
    Ok(AiSqlResponse {
        explanation,
        sql,
        is_read_only: is_ro,
        model_used,
    })
}

pub async fn test_connection(cfg: &AiConfig) -> Result<String, String> {
    let (raw, model_used) = invoke_provider(
        cfg,
        "Reply with exactly: OK",
        &[],
        "Ping",
    )
    .await?;
    let preview = raw.trim().lines().next().unwrap_or("OK");
    Ok(format!("Connected to {} ({})", model_used, preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn sql_safety_classifier_blocks_writes_and_allows_reads() {
        assert!(is_read_only_sql("SELECT TOP 100 * FROM [dbo].[orders];"));
        assert!(is_read_only_sql("-- comment\nWITH cte AS (SELECT 1 AS a) SELECT * FROM cte"));
        assert!(is_read_only_sql("SELECT 'DELETE FROM users' AS note FROM dbo.logs"));
        assert!(is_read_only_sql("EXPLAIN SELECT * FROM orders"));

        assert!(!is_read_only_sql("DROP TABLE dbo.orders"));
        assert!(!is_read_only_sql("DELETE FROM dbo.orders WHERE id = 1"));
        assert!(!is_read_only_sql("SELECT 1; DROP TABLE dbo.orders"));
        assert!(!is_read_only_sql("WITH c AS (SELECT 1 AS id) DELETE FROM dbo.orders"));
        assert!(!is_read_only_sql("SELECT * INTO dbo.backup_tbl FROM dbo.orders"));
        assert!(!is_read_only_sql("UPDATE dbo.orders SET total = 0"));
        assert!(!is_read_only_sql("EXEC sp_who2"));
        assert!(!is_read_only_sql("EXPLAIN ANALYZE SELECT * FROM orders"));
        assert!(!is_read_only_sql("EXPLAIN (ANALYZE, BUFFERS) SELECT * FROM orders"));
        assert!(!is_read_only_sql("ATTACH '/tmp/evil.db' AS evil"));
        assert!(!is_read_only_sql("PRAGMA table_info('users')"));
        assert!(!is_read_only_sql("DO $$ BEGIN DELETE FROM users; END $$"));
        assert!(is_read_only_sql("SELECT '🎉 café — test' AS label"));
        assert!(is_read_only_sql("SELECT COUNT(*) FROM a; SELECT COUNT(*) FROM b; WITH c AS (SELECT 1) SELECT * FROM c;"));
        assert!(!is_read_only_sql("SELECT 1; EXEC sp_who2"));
        assert!(!is_read_only_sql("SELECT 1; SELECT * INTO dbo.tmp FROM dbo.orders"));
        assert!(!is_read_only_sql("SELECT 1; SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED"));
        assert!(is_read_only_sql(
            "WITH clk AS (SELECT 1) SELECT TRY_CAST(REPLACE(run_start, 'T', ' ') AS datetime2) FROM audit.litmos_bronze_run_log"
        ));
        assert!(is_read_only_sql("SELECT REPLACE (name, 'a', 'b') FROM dbo.items"));
        assert!(!is_read_only_sql("REPLACE INTO dbo.orders VALUES (1)"));
        assert!(!is_read_only_sql("CREATE OR REPLACE VIEW dbo.v AS SELECT 1"));
        assert!(!is_read_only_sql("WITH c AS (SELECT 1) REPLACE dbo.orders VALUES (1)"));
        assert!(!is_read_only_sql("SELECT REPLACE(a, 'x', 'y'); DROP TABLE dbo.orders"));
    }

    #[test]
    fn extracts_fenced_sql_and_explanation() {
        let raw = "Here is your rolling total query:\n```sql\nSELECT id, SUM(total) OVER (ORDER BY dt) FROM orders;\n```\nUses a window function.";
        let (exp, sql) = extract_sql_block(raw);
        assert!(exp.contains("rolling total"));
        assert!(exp.contains("window function"));
        assert_eq!(
            sql.as_deref(),
            Some("SELECT id, SUM(total) OVER (ORDER BY dt) FROM orders;")
        );
    }

    #[tokio::test]
    async fn mock_openai_compatible_generate_sql() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let _ = sock.read(&mut buf).await;
            let body = json!({
                "choices": [{
                    "message": {
                        "content": "Top 10 orders by total.\n```sql\nSELECT TOP 10 id, total FROM [dbo].[orders] ORDER BY total DESC;\n```"
                    }
                }]
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let cfg = AiConfig {
            provider: AiProviderKind::OpenaiCompatible,
            endpoint: format!("http://{}/v1", addr),
            model: "local-sql-model".into(),
            api_key: String::new(),
            tenant_id: String::new(),
            use_entra_sso: false,
            auto_dry_run: true,
        };
        let req = AiSqlRequest {
            prompt: "top 10 orders".into(),
            engine: "fabric".into(),
            database: "Analytics".into(),
            current_sql: String::new(),
            schema_context: "TABLE dbo.orders (id, total)".into(),
            error_feedback: String::new(),
            plan_summary: String::new(),
            history: vec![],
        };

        let res = generate_sql(&cfg, &req).await.expect("mock AI should succeed");
        assert!(res.is_read_only);
        assert!(res.sql.unwrap().contains("SELECT TOP 10"));
        srv.await.unwrap();
    }

    #[test]
    fn handles_multibyte_utf8_and_quoted_semicolons() {
        // H17: Multibyte UTF-8 line starting with non-ASCII bytes must never panic on GO check
        assert!(is_read_only_sql("SELECT '🎉' AS emoji\n€100_alias"));
        // M23: Semicolons inside single quotes, double quotes, bracketed idents, backticks, comments, and $$ blocks
        assert!(!has_multiple_sql_statements("SELECT 'North;South' AS region;"));
        assert!(!has_multiple_sql_statements("SELECT 1 AS [north;south];"));
        assert!(!has_multiple_sql_statements("SELECT 1 AS `north;south`;"));
        assert!(!has_multiple_sql_statements("SELECT $$a;b;c$$ AS body -- comment ; here\n;"));
        assert!(has_multiple_sql_statements("SELECT 1; SELECT 2;"));
    }

    #[test]
    fn m23_read_only_guard_allows_simple_as_quoted_semicolon_aliases_and_rejects_ambiguous_or_unsafe() {
        // Allowed: simple bracketed or backtick-quoted identifiers after AS containing semicolons
        assert!(is_read_only_sql("SELECT 1 AS [north;south] WHERE 1=0"));
        assert!(is_read_only_sql("SELECT 1 AS [north;south]"));
        assert!(is_read_only_sql("SELECT 1 AS [north;south];"));
        assert!(is_read_only_sql("SELECT 1 AS `north;south` WHERE 1=0"));
        assert!(is_read_only_sql("SELECT 1 as `north_1;south-2`;"));
        assert!(is_read_only_sql("SELECT 1 AS [a;b], 2 AS `c;d` FROM [dbo].[t] WHERE 1=0"));
        assert!(is_read_only_sql("SELECT 1 AS [a;b;c] WHERE 1=0"));
        assert!(is_read_only_sql("SELECT 1 AS [café;naïve] WHERE 1=0"));
        assert!(is_read_only_sql("WITH cte AS (SELECT 1 AS [north;south]) SELECT * FROM cte"));
        assert!(is_read_only_sql("SELECT 1 AS [north;south]; SELECT 2 AS `east;west`;"));
        assert!(is_read_only_sql("SELECT 1 AS [Total Sales] WHERE 1=0"));

        // Rejected: forbidden keywords must NEVER be hidden inside bracket/backtick aliases
        assert!(!is_read_only_sql("SELECT 1 AS [north;DROP] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [DROP] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS `north;delete` WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;PRAGMA] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;ATTACH] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;INSERT] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;INTO] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;REPLACE] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;DROP-table] WHERE 1=0"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south] INTO dbo.bak FROM dbo.t"));

        // Rejected: real second write/non-read-only statements after a valid simple alias
        assert!(!is_read_only_sql("SELECT 1 AS [north;south]; DROP TABLE users"));
        assert!(!is_read_only_sql("SELECT 1 AS `north;south`; DELETE FROM users"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south]; PRAGMA table_info('t')"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south]; ATTACH '/tmp/x.db' AS x"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south]\nGO"));

        // Rejected: arbitrary bracket/backtick blocks NOT after AS (must not weaken other dialects)
        assert!(!is_read_only_sql("SELECT [north;south] FROM t"));
        assert!(!is_read_only_sql("SELECT `north;south` FROM t"));
        assert!(!is_read_only_sql("SELECT arr[1;2] FROM t"));
        assert!(!is_read_only_sql("SELECT 1 FROM [north;south]"));
        assert!(!is_read_only_sql("SELECT 1 ALIAS [north;south]"));
        assert!(!is_read_only_sql("SELECT t.as [north;south] FROM t"));
        assert!(!is_read_only_sql("SELECT 'AS ' [north;south]"));
        assert!(!is_read_only_sql("SELECT 1 /* AS */ [north;south]"));
        assert!(!is_read_only_sql("SELECT 1 AS [a;b] [c;d]"));

        // Rejected: ambiguous / malformed / smuggled alias forms
        assert!(!is_read_only_sql("SELECT 1 AS [north;south"));
        assert!(!is_read_only_sql("SELECT 1 AS `north;south"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;SELECT 1"));
        assert!(!is_read_only_sql("SELECT 1 AS [north; SELECT 1]"));
        assert!(!is_read_only_sql("SELECT 1 AS [a;SELECT;b]"));
        assert!(!is_read_only_sql("SELECT 1 AS [a;CHECKPOINT;b]"));
        assert!(!is_read_only_sql("SELECT 1 AS [a;GO]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north; south]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north]]south;east]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south]] ; SELECT 2"));
        assert!(!is_read_only_sql("SELECT 1 AS `north;south`` ; SELECT 2"));
        assert!(!is_read_only_sql("SELECT 1 AS [north[;south]]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;\nsouth]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north; -- ] ; DROP TABLE users"));
        assert!(!is_read_only_sql("SELECT 1 AS [north; /* ] ; DROP TABLE users */]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north; ' ] ; DROP TABLE users --']"));
        assert!(!is_read_only_sql("SELECT 1 AS [north--] ; DROP TABLE users"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south=1]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south()]"));
        assert!(!is_read_only_sql("SELECT 1 AS [;]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;]"));
        assert!(!is_read_only_sql("SELECT 1 AS [;south]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;;south]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;--south]"));
        assert!(!is_read_only_sql("SELECT 1 AS [north;south].col"));
    }
}
