//! Pure-Rust Upstream Code, Notebook, Pipeline, Stored Procedure & Local Repo Lineage Parser (v1.0.0).
//!
//! Extracts `SOURCE SYSTEMS ──► NOTEBOOKS / PIPELINES / PROCS ──► SQL TABLES / VIEWS` across:
//! - Jupyter `.ipynb` & Python `.py` (PySpark, Spark SQL, Delta Live Tables, AWS Glue, REST APIs, JDBC, S3/ADLS/GCS)
//! - dbt & SQL `.sql` scripts (`{{ ref() }}`, `{{ source() }}`, Stored Procs, Functions, Tasks, Dynamic Tables,
//!   Materialized Views, PolyBase, Linked Servers, FDWs, ClickHouse Table Engines, DuckDB `read_parquet`/`ATTACH`)
//! - Microsoft Fabric Data Pipeline JSON (`Copy`, `TridentNotebook`, `SynapseNotebook`, `SqlServerStoredProcedure`, `WebActivity`)
//! - Universal Local Repo Folder attach (`.ipynb`, `.py`, `.sql`, `pipeline-content.json`) working with ANY of the 13 engines!

use crate::e2e_lineage::extract_qualified_sql_table_refs;
use crate::models::{ExternalColumnLineageEdge, ExternalUpstreamEdge, ExternalUpstreamNode};
use crate::safety::validate_repo_input_path;
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_REPO_FILES: usize = 512;
const MAX_REPO_DIRS: usize = 1024;
const MAX_REPO_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_REPO_TOTAL_BYTES: u64 = 48 * 1024 * 1024;

/// One paired `(source -> target)` entry discovered inside a metadata-driven Python config dict
/// (e.g. `TABLE_CONFIG = { "emp": { "bronze_table": "Bronze.dbo.raw_employees", "silver_table": "hr.dim_emp" } }`
/// or `OBJECT_CONFIG = { "opp": { "sf_object": "Opportunity", "bronze_table": "crm.raw_opportunity" } }`).
#[derive(Debug, Clone, Default)]
pub struct ConfigTableMapping {
    pub entry_key: String,
    pub source_table: Option<(String, String, String)>,
    pub target_table: (String, String, String),
    pub source_system: Option<(String, String, String)>,
}

/// Parsed inputs, outputs, external source systems, and sub-calls from one code artifact.
#[derive(Debug, Clone, Default)]
pub struct ParsedCodeLineage {
    /// `(db, schema, table)` read from warehouse/lakehouse
    pub table_reads: Vec<(String, String, String)>,
    /// `(db, schema, table)` written/materialized to warehouse/lakehouse
    pub table_writes: Vec<(String, String, String)>,
    /// `(engine_kind, label, detail)` external upstream source systems (REST APIs, S3, ADLS, JDBC, Kafka, Linked Server, SaaS)
    pub source_systems: Vec<(String, String, String)>,
    /// Downstream notebooks/procs invoked by this pipeline/script
    pub called_artifacts: Vec<String>,
    /// Per-entry mappings for multi-table config-driven notebooks (materialized as isolated virtual task nodes)
    pub config_entries: Vec<ConfigTableMapping>,
}

/// Sanitize a URI/URL/JDBC/ODBC string to strip embedded credentials, connection-string secrets, and query tokens.
pub fn sanitize_endpoint_for_display(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    // Strip query string (?sig=..., ?token=..., ?key=...) & fragment
    let no_query = trimmed.split('?').next().unwrap_or(trimmed);
    let no_frag = no_query.split('#').next().unwrap_or(no_query);

    // Redact semicolon-, comma-, and space-delimited connection-string secrets (JDBC / ODBC / libpq / Azure Storage)
    let sensitive_keys = [
        "password",
        "pwd",
        "secret",
        "token",
        "key",
        "apikey",
        "api_key",
        "sig",
        "sas",
        "accountkey",
        "sharedaccesssignature",
        "client_secret",
        "clientsecret",
        "access_key",
        "accesskey",
        "secretkey",
        "secret_key",
        "privatekey",
        "private_key",
        "auth",
        "authorization",
        "bearer",
        "credential",
    ];
    let redact_kv_segment = |part: &str| -> String {
        if let Some((k, _v)) = part.split_once('=') {
            let k_low = k.trim().trim_matches(|c| matches!(c, '\'' | '"')).to_ascii_lowercase();
            if sensitive_keys.iter().any(|sk| k_low == *sk || k_low.contains(sk)) {
                return format!("{}=[REDACTED]", k.trim());
            }
        }
        part.to_string()
    };
    let redacted_semi = if no_frag.contains(';') {
        no_frag
            .split(';')
            .map(redact_kv_segment)
            .collect::<Vec<_>>()
            .join(";")
    } else if no_frag.contains('=') && (no_frag.contains(' ') || no_frag.contains(',')) {
        no_frag
            .split_whitespace()
            .map(|tok| {
                if tok.contains(',') {
                    tok.split(',').map(redact_kv_segment).collect::<Vec<_>>().join(",")
                } else {
                    redact_kv_segment(tok)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        redact_kv_segment(no_frag)
    };

    // Strip `user:pass@` inside `scheme://user:pass@host/...`
    if let Some(scheme_pos) = redacted_semi.find("://") {
        let scheme = &redacted_semi[..scheme_pos + 3];
        let rest = &redacted_semi[scheme_pos + 3..];
        let delim = rest.find(|c| c == '/' || c == ';').unwrap_or(rest.len());
        let authority = &rest[..delim];
        let tail = &rest[delim..];
        let clean_auth = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
        return format!("{}{}{}", scheme, clean_auth, tail);
    }

    // Strip `user/pass@` or `user:pass@` without `://` (e.g. `jdbc:oracle:thin:user/p@ss:w@host:1521:sid` or `admin:sec:ret@host:5432`)
    if let Some(at_pos) = redacted_semi.rfind('@') {
        let before_at = &redacted_semi[..at_pos];
        let after_at = &redacted_semi[at_pos + 1..];
        if before_at.to_ascii_lowercase().starts_with("jdbc:") {
            let split_colon = if let Some(first_slash) = before_at.find('/') {
                before_at[..first_slash].rfind(':')
            } else {
                before_at.rfind(':')
            };
            if let Some(colon_idx) = split_colon {
                let prefix = &before_at[..colon_idx + 1];
                let cred_part = &before_at[colon_idx + 1..];
                if !cred_part.is_empty() {
                    return format!("{}[REDACTED]@{}", prefix, after_at);
                }
            }
        }
        return after_at.to_string();
    }

    redacted_semi
}

/// Extract Microsoft Fabric's attached `default_lakehouse_name` from a Jupyter `.ipynb` JSON document (if present).
pub fn extract_ipynb_default_lakehouse(ipynb_json: &str) -> Option<String> {
    let val = serde_json::from_str::<Value>(ipynb_json).ok()?;
    val.pointer("/metadata/dependencies/lakehouse/default_lakehouse_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Extract `default_lakehouse_name` from Fabric `# META` headers AND `# MAGIC %%sql` cells from a `.py` Fabric notebook!
pub fn extract_fabric_py_meta_and_sql(py_src: &str) -> (Option<String>, Vec<String>) {
    let mut default_lh: Option<String> = None;
    let mut sql_cells: Vec<String> = Vec::new();
    let mut in_sql_cell = false;
    let mut cur_sql = String::new();

    for line in py_src.lines() {
        let trimmed = line.trim();
        if default_lh.is_none() && trimmed.contains("default_lakehouse_name") {
            if let Some((_, rhs)) = trimmed.split_once("default_lakehouse_name") {
                if let Some((_, after_colon)) = rhs.split_once(':') {
                    let clean = after_colon
                        .trim()
                        .trim_end_matches(',')
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .trim();
                    if !clean.is_empty() && clean.len() <= 128 {
                        default_lh = Some(clean.to_string());
                    }
                }
            }
        }
        if trimmed.starts_with("# CELL ") || trimmed.starts_with("# METADATA ") {
            if in_sql_cell && !cur_sql.trim().is_empty() {
                sql_cells.push(cur_sql.trim().to_string());
                cur_sql.clear();
            }
            in_sql_cell = false;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# MAGIC") {
            let m = rest.trim_start();
            let ml = m.to_ascii_lowercase();
            if ml.starts_with("%%sql") || ml.starts_with("%sql") {
                if in_sql_cell && !cur_sql.trim().is_empty() {
                    sql_cells.push(cur_sql.trim().to_string());
                    cur_sql.clear();
                }
                in_sql_cell = true;
                continue;
            }
            if ml.starts_with("%%") {
                if in_sql_cell && !cur_sql.trim().is_empty() {
                    sql_cells.push(cur_sql.trim().to_string());
                    cur_sql.clear();
                }
                in_sql_cell = false;
                continue;
            }
            if in_sql_cell {
                cur_sql.push_str(m);
                cur_sql.push('\n');
            }
        } else if in_sql_cell && !trimmed.is_empty() && !trimmed.starts_with('#') {
            if !cur_sql.trim().is_empty() {
                sql_cells.push(cur_sql.trim().to_string());
                cur_sql.clear();
            }
            in_sql_cell = false;
        }
    }
    if in_sql_cell && !cur_sql.trim().is_empty() {
        sql_cells.push(cur_sql.trim().to_string());
    }
    (default_lh, sql_cells)
}

/// Extract `(lakehouse_db, schema, table)` from a Fabric OneLake path such as:
/// - `abfss://.../Bronze.Lakehouse/Tables/erp/raw_orders`
/// - `abfss://.../SilverLakehouse.Lakehouse/Tables/fact_orders`
/// - `Tables/erp/fact_orders` or `Tables/fact_orders`
fn parse_onelake_table_path(path: &str) -> Option<(String, String, String)> {
    let t = path.trim();
    let low = t.to_ascii_lowercase();
    if low.starts_with("abfss://")
        || low.starts_with("wasbs://")
        || low.contains(".lakehouse/tables/")
        || low.contains(".warehouse/tables/")
    {
        let idx = low.find("/tables/")?;
        let prefix = &t[..idx];
        let lh_db = prefix
            .rsplit('/')
            .next()
            .and_then(|seg| {
                let s_low = seg.to_ascii_lowercase();
                if s_low.ends_with(".lakehouse") {
                    Some(seg[..seg.len() - ".lakehouse".len()].to_string())
                } else if s_low.ends_with(".warehouse") {
                    Some(seg[..seg.len() - ".warehouse".len()].to_string())
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let rest = &t[idx + 8..];
        let segs: Vec<&str> = rest
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('*') && is_plausible_ident(s))
            .collect();
        let (sch, tbl) = if segs.len() >= 2 {
            (segs[0].to_string(), segs[1].to_string())
        } else if segs.len() == 1 {
            (String::new(), segs[0].to_string())
        } else {
            return None;
        };
        return Some((lh_db, sch, tbl));
    }
    if low.starts_with("tables/") {
        let rest = &t[7..];
        let segs: Vec<&str> = rest
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains('*') && is_plausible_ident(s))
            .collect();
        let (sch, tbl) = if segs.len() >= 2 {
            (segs[0].to_string(), segs[1].to_string())
        } else if segs.len() == 1 {
            (String::new(), segs[0].to_string())
        } else {
            return None;
        };
        return Some((String::new(), sch, tbl));
    }
    None
}

/// Infer whether a OneLake path literal in `code` is used for writing (`true`) or reading (`false`)
/// by inspecting the local line(s) containing `lit` rather than the entire file.
fn infer_onelake_literal_is_write(code: &str, lit: &str) -> bool {
    let mut saw_read = false;
    let mut saw_write = false;
    for line in code.lines() {
        if !line.contains(lit) {
            continue;
        }
        let l = line.to_ascii_lowercase();
        if l.contains(".save(")
            || l.contains(".write")
            || l.contains("saveastable")
            || l.contains("totable(")
            || l.contains("insertinto")
            || l.contains("target")
            || l.contains("dest")
            || l.contains("output")
            || l.contains("sink")
            || l.contains("merge(")
        {
            saw_write = true;
        }
        if l.contains(".load(")
            || l.contains(".read")
            || l.contains(".parquet(")
            || l.contains(".delta(")
            || l.contains(".csv(")
            || l.contains(".json(")
            || l.contains("source")
            || l.contains("src_")
            || l.contains("input")
            || l.contains("from_")
        {
            saw_read = true;
        }
    }
    if saw_read && !saw_write {
        return false;
    }
    if saw_write && !saw_read {
        return true;
    }
    // Tie-breaker: Bronze paths default to read if the file also writes elsewhere
    let lit_low = lit.to_ascii_lowercase();
    if lit_low.contains("bronze.lakehouse") || lit_low.contains("/raw/") {
        return false;
    }
    saw_write
}

/// Extract source code text from a Jupyter `.ipynb` JSON document (including `%%sql` / `%sql` magic cells).
pub fn extract_ipynb_source(ipynb_json: &str) -> (String, Vec<String>) {
    let Ok(val) = serde_json::from_str::<Value>(ipynb_json) else {
        return (ipynb_json.to_string(), Vec::new());
    };
    let Some(cells) = val.get("cells").and_then(|c| c.as_array()) else {
        return (ipynb_json.to_string(), Vec::new());
    };
    let mut py_code = String::new();
    let mut sql_cells = Vec::new();
    for cell in cells {
        let ctype = cell.get("cell_type").and_then(|v| v.as_str()).unwrap_or("");
        if ctype != "code" {
            continue;
        }
        let src = match cell.get("source") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(""),
            _ => continue,
        };
        let trimmed = src.trim();
        if trimmed.is_empty() {
            continue;
        }
        let first_line = trimmed.lines().next().unwrap_or("").trim().to_ascii_lowercase();
        if first_line.starts_with("%%sql") || first_line.starts_with("%sql") {
            let body: String = trimmed.lines().skip(1).collect::<Vec<_>>().join("\n");
            if !body.trim().is_empty() {
                sql_cells.push(body);
            }
        } else {
            py_code.push_str(&src);
            py_code.push('\n');
        }
    }
    (py_code, sql_cells)
}

/// Scan Python `def fn(...):` helpers whose body executes SQL/Delta writes (`INSERT INTO`,
/// `INSERT OVERWRITE`, `CREATE TABLE`, `MERGE INTO`, `saveAsTable`, `toTable`, `.save(`)
/// and return their names (e.g. `_sql_overwrite`, `_sql_create`, `_sql_merge`, `_sql_append`, `write_delta`).
fn detect_python_write_helpers(code: &str) -> Vec<String> {
    let mut helpers = Vec::new();
    let lines: Vec<&str> = code.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim_start();
        if let Some(after_def) = trimmed.strip_prefix("def ") {
            let def_indent = raw.len() - trimmed.len();
            if let Some(paren) = after_def.find('(') {
                let fn_name = after_def[..paren].trim();
                let params = after_def[paren + 1..]
                    .split(')')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let has_table_param = params.contains("table")
                    || params.contains("target")
                    || params.contains("dest")
                    || params.contains("output");
                if !fn_name.is_empty()
                    && has_table_param
                    && fn_name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    let mut body = String::new();
                    let mut j = i + 1;
                    while j < lines.len() {
                        let b = lines[j];
                        let bt = b.trim_start();
                        if !bt.is_empty() && !bt.starts_with('#') {
                            let bi = b.len() - bt.len();
                            if bi <= def_indent {
                                break;
                            }
                            body.push_str(bt);
                            body.push('\n');
                        }
                        j += 1;
                    }
                    let bl = body.to_ascii_lowercase();
                    if bl.contains("insert into")
                        || bl.contains("insert overwrite")
                        || bl.contains("merge into")
                        || bl.contains("create table")
                        || bl.contains("create or replace table")
                        || bl.contains("saveastable")
                        || bl.contains("totable(")
                        || bl.contains(".save(")
                    {
                        helpers.push(fn_name.to_string());
                    }
                }
            }
        }
        i += 1;
    }
    helpers
}

/// Extract top-level Python target table constants (`SILVER_TABLE = "schema.tbl"`, `TARGET_TABLE = ...`, etc.)
/// when the notebook actually performs SQL/Delta write operations.
fn extract_python_target_table_constants(code: &str) -> Vec<(String, String, String)> {
    let low_all = code.to_ascii_lowercase();
    let has_any_write = low_all.contains("insert into")
        || low_all.contains("insert overwrite")
        || low_all.contains("merge into")
        || low_all.contains("create table")
        || low_all.contains("saveastable")
        || low_all.contains("totable(")
        || low_all.contains(".write");
    if !has_any_write {
        return Vec::new();
    }
    let mut explicit_targets = Vec::new();
    let mut bronze_targets = Vec::new();
    for line in code.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((lhs, rhs)) = t.split_once('=') else { continue };
        if rhs.starts_with('=') {
            continue;
        }
        let var_low = lhs.trim().to_ascii_lowercase();
        let is_explicit = matches!(
            var_low.as_str(),
            "silver_table"
                | "target_table"
                | "gold_table"
                | "dest_table"
                | "destination_table"
                | "output_table"
        );
        let is_bronze = var_low == "bronze_table";
        if !is_explicit && !is_bronze {
            continue;
        }
        let rv_raw = rhs.split('#').next().unwrap_or(rhs).trim();
        let rv = rv_raw
            .strip_prefix("f\"")
            .map(|s| format!("\"{}", s))
            .or_else(|| rv_raw.strip_prefix("F\"").map(|s| format!("\"{}", s)))
            .or_else(|| rv_raw.strip_prefix("f'").map(|s| format!("'{}", s)))
            .or_else(|| rv_raw.strip_prefix("F'").map(|s| format!("'{}", s)))
            .unwrap_or_else(|| rv_raw.to_string());
        if let Some(unquoted) = rv
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| rv.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        {
            if !unquoted.contains('{') && !unquoted.contains('}') {
                if let Some(parsed) = split_table_identifier(unquoted) {
                    if !is_etl_telemetry_table(&parsed.2) {
                        if is_explicit {
                            explicit_targets.push(parsed);
                        } else {
                            bronze_targets.push(parsed);
                        }
                    }
                }
            }
        }
    }
    // In a Silver/Gold notebook that defines BOTH `BRONZE_TABLE` and `SILVER_TABLE`,
    // `BRONZE_TABLE` is the input source — NEVER treat it as a write target!
    if !explicit_targets.is_empty() {
        explicit_targets
    } else {
        bronze_targets
    }
}

/// Extract paired `(source -> target)` entries from Python config dictionaries inside metadata-driven
/// medallion notebooks (e.g. `TABLE_CONFIG` with `"bronze_table"` + `"silver_table"`, or
/// `OBJECT_CONFIG` with `"sf_object"` + `"bronze_table"`).
fn extract_python_config_mappings(code: &str) -> Vec<ConfigTableMapping> {
    let mut results: Vec<ConfigTableMapping> = Vec::new();
    let mut seen_targets: HashSet<(String, String, String)> = HashSet::new();

    // Walk `{ ... }` dict blocks while properly skipping single/double/triple-quoted strings and `#` comments.
    let bytes = code.as_bytes();
    let mut stack: Vec<usize> = Vec::new();
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 2 < bytes.len() && bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
            i += 3;
            while i + 2 < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                    i += 3;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if i + 2 < bytes.len() && bytes[i] == b'\'' && bytes[i + 1] == b'\'' && bytes[i + 2] == b'\'' {
            i += 3;
            while i + 2 < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' && bytes[i + 1] == b'\'' && bytes[i + 2] == b'\'' {
                    i += 3;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            let q = b;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'{' {
            stack.push(i);
        } else if b == b'}' {
            if let Some(start) = stack.pop() {
                // Allow config entries up to 32 KB (entries with large column_map dicts routinely exceed 4 KB)
                if i > start + 10 && (i - start) <= 32768 {
                    blocks.push((start, i));
                }
            }
        }
        i += 1;
    }

    // Sort smallest blocks first so per-entry dicts are always preferred over enclosing container dicts
    blocks.sort_by_key(|(s, e)| e - s);

    let count_key_entries = |block: &str, key: &str| -> usize {
        let pat_dq = format!("\"{}\"", key);
        let pat_sq = format!("'{}'", key);
        block
            .lines()
            .filter(|line| {
                let t = line.trim();
                if t.starts_with('#') {
                    return false;
                }
                let code_part = t.split('#').next().unwrap_or(t);
                (code_part.contains(&pat_dq) || code_part.contains(&pat_sq))
                    && code_part.contains(':')
            })
            .count()
    };

    let extract_kv = |block: &str, keys: &[&str]| -> Option<String> {
        for line in block.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                continue;
            }
            for &k in keys {
                let pat_dq = format!("\"{}\"", k);
                let pat_sq = format!("'{}'", k);
                let rest = trimmed
                    .split_once(&pat_dq)
                    .or_else(|| trimmed.split_once(&pat_sq))
                    .map(|(_, r)| r);
                if let Some(after_k) = rest {
                    if let Some((_, after_colon)) = after_k.split_once(':') {
                        let rv_raw = after_colon
                            .split('#')
                            .next()
                            .unwrap_or(after_colon)
                            .trim()
                            .trim_end_matches(',')
                            .trim();
                        let rv = rv_raw
                            .strip_prefix("f\"")
                            .map(|s| format!("\"{}", s))
                            .or_else(|| rv_raw.strip_prefix("F\"").map(|s| format!("\"{}", s)))
                            .or_else(|| rv_raw.strip_prefix("f'").map(|s| format!("'{}", s)))
                            .or_else(|| rv_raw.strip_prefix("F'").map(|s| format!("'{}", s)))
                            .unwrap_or_else(|| rv_raw.to_string());
                        if let Some(val) = rv
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .or_else(|| rv.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                        {
                            let clean = val.trim();
                            if !clean.is_empty() && clean.len() <= 160 && !clean.contains('{') {
                                return Some(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
        None
    };

    for (start, end) in blocks {
        let block = &code[start..=end];
        // Ignore outer container dicts that wrap multiple table entries
        if count_key_entries(block, "silver_table") > 1
            || count_key_entries(block, "bronze_table") > 1
            || count_key_entries(block, "target_table") > 1
        {
            continue;
        }
        let silver_val = extract_kv(
            block,
            &["silver_table", "target_table", "gold_table", "dest_table", "destination_table", "output_table"],
        );
        let bronze_val = extract_kv(block, &["bronze_table", "source_table", "input_table", "src_table"]);
        let sf_obj = extract_kv(block, &["sf_object", "salesforce_object", "sobject"]);
        let api_src = extract_kv(block, &["api_endpoint", "endpoint", "source_entity", "api_object", "entity"]);

        if let Some(tgt_raw) = silver_val {
            if let Some(tgt) = split_table_identifier(&tgt_raw) {
                if !is_etl_telemetry_table(&tgt.2) {
                    let src_tbl = bronze_val.as_deref().and_then(split_table_identifier);
                    let src_sys = sf_obj.map(|o| ("salesforce".to_string(), format!("Salesforce · {}", o), o));
                    if src_tbl.is_some() || src_sys.is_some() {
                        let k = (tgt.0.to_ascii_lowercase(), tgt.1.to_ascii_lowercase(), tgt.2.to_ascii_lowercase());
                        if seen_targets.insert(k) {
                            results.push(ConfigTableMapping {
                                entry_key: tgt.2.clone(),
                                source_table: src_tbl,
                                target_table: tgt,
                                source_system: src_sys,
                            });
                        }
                    }
                }
            }
        } else if let Some(brz_raw) = bronze_val {
            // Bronze ingestion config: `"sf_object": "Opportunity", "bronze_table": "crm.raw_opportunity"`
            if let Some(mut tgt) = split_table_identifier(&brz_raw) {
                if tgt.0.is_empty() {
                    tgt.0 = "Bronze".to_string();
                }
                if !is_etl_telemetry_table(&tgt.2) {
                    let src_sys = sf_obj
                        .map(|o| ("salesforce".to_string(), format!("Salesforce · {}", o), o))
                        .or_else(|| api_src.map(|o| ("rest_api".to_string(), format!("API · {}", o), o)));
                    if src_sys.is_some() {
                        let k = (tgt.0.to_ascii_lowercase(), tgt.1.to_ascii_lowercase(), tgt.2.to_ascii_lowercase());
                        if seen_targets.insert(k) {
                            results.push(ConfigTableMapping {
                                entry_key: tgt.2.clone(),
                                source_table: None,
                                target_table: tgt,
                                source_system: src_sys,
                            });
                        }
                    }
                }
            }
        }
    }

    results
}

/// Resolve simple Python string constant assignments (`var = "literal"`) and substitute `{var}`
/// inside f-strings or direct variable call arguments like `saveAsTable(target_table)`.
fn expand_python_string_vars(code: &str) -> String {
    let mut vars: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for line in code.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((lhs, rhs)) = trimmed.split_once('=') {
            // Skip `==`, `!=`, `<=`, `>=`, `+=`, etc.
            if rhs.starts_with('=')
                || lhs.ends_with('!')
                || lhs.ends_with('<')
                || lhs.ends_with('>')
                || lhs.ends_with('+')
                || lhs.ends_with('-')
            {
                continue;
            }
            let var_name = lhs.trim();
            if !var_name.is_empty()
                && var_name.len() <= 64
                && var_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
                && var_name
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_alphabetic() || c == '_')
                    .unwrap_or(false)
            {
                let rv = rhs.split('#').next().unwrap_or(rhs).trim();
                let unquoted = if (rv.starts_with('"') && rv.ends_with('"') && rv.len() >= 2)
                    || (rv.starts_with('\'') && rv.ends_with('\'') && rv.len() >= 2)
                {
                    Some(&rv[1..rv.len() - 1])
                } else {
                    None
                };
                if let Some(val) = unquoted {
                    // Reject `{`/`}` inside values to prevent recursive/exponential expansion DoS
                    if !val.is_empty()
                        && val.len() <= 160
                        && !val.contains('\n')
                        && !val.contains('{')
                        && !val.contains('}')
                    {
                        vars.insert(var_name.to_string(), val.to_string());
                    }
                }
            }
        }
    }
    if vars.is_empty() {
        return code.to_string();
    }
    const MAX_EXPANDED_BYTES: usize = 2 * 1024 * 1024;
    let mut out = code.to_string();
    for (k, v) in &vars {
        if out.len() >= MAX_EXPANDED_BYTES {
            break;
        }
        let brace_pat = format!("{{{}}}", k);
        if out.contains(&brace_pat) {
            out = out.replace(&brace_pat, v);
        }
        // Also substitute bare `saveAsTable(var)`, `spark.table(var)`, `toTable(var)`, and `(..., var)` helper args
        for call in [
            "saveAsTable(",
            "insertInto(",
            "toTable(",
            "spark.table(",
            "spark.read.table(",
            "DeltaTable.forName(spark, ",
        ] {
            let pat = format!("{}{})", call, k);
            if out.contains(&pat) {
                out = out.replace(&pat, &format!("{}\"{}\")", call, v));
            }
        }
        let arg_comma = format!(", {})", k);
        if out.contains(&arg_comma) {
            out = out.replace(&arg_comma, &format!(", \"{}\")", v));
        }
        let arg_first = format!("({}, ", k);
        if out.contains(&arg_first) {
            out = out.replace(&arg_first, &format!("(\"{}\", ", v));
        }
    }
    out
}

/// Extract `(database, schema, table)` reads and writes from AWS Glue DynamicFrame / Sink APIs:
/// - `create_dynamic_frame.from_catalog(database="...", table_name="...")`
/// - `create_dynamic_frame_from_catalog(database="...", table_name="...")`
/// - `write_dynamic_frame.from_catalog(..., database="...", table_name="...")`
/// - `write_dynamic_frame_from_catalog(..., database="...", table_name="...")`
/// - `setCatalogInfo(catalogDatabase="...", catalogTableName="...")`
fn extract_glue_catalog_calls(
    code: &str,
) -> (Vec<(String, String, String)>, Vec<(String, String, String)>) {
    let mut reads = Vec::new();
    let mut writes = Vec::new();

    let extract_kw_str = |body: &str, key: &str| -> Option<String> {
        let mut off = 0usize;
        while let Some(pos) = body[off..].find(key) {
            let abs = off + pos;
            let prev_ok = abs == 0
                || !body.as_bytes()[abs - 1].is_ascii_alphanumeric()
                    && body.as_bytes()[abs - 1] != b'_';
            let after = &body[abs + key.len()..];
            let trimmed = after.trim_start();
            if prev_ok && trimmed.starts_with('=') && !trimmed.starts_with("==") {
                let val_part = trimmed[1..].trim_start();
                let quote = val_part.as_bytes().first().copied();
                if quote == Some(b'"') || quote == Some(b'\'') {
                    let qch = quote.unwrap() as char;
                    let rest = &val_part[1..];
                    if let Some(end_q) = rest.find(qch) {
                        let s = rest[..end_q].trim();
                        if !s.is_empty() && !s.contains('{') && !s.contains('$') {
                            return Some(s.to_string());
                        }
                    }
                }
            }
            off = abs + key.len();
        }
        None
    };

    let scan_calls = |pattern: &str| -> Vec<String> {
        let mut bodies = Vec::new();
        let bytes = code.as_bytes();
        let mut off = 0usize;
        while let Some(pos) = code[off..].find(pattern) {
            let start = off + pos + pattern.len();
            let mut depth = 1i32;
            let mut in_q: Option<u8> = None;
            let mut i = start;
            while i < bytes.len() && i < start + 1500 {
                let b = bytes[i];
                if let Some(q) = in_q {
                    if b == b'\\' && i + 1 < bytes.len() {
                        i += 2;
                        continue;
                    }
                    if b == q {
                        in_q = None;
                    }
                } else if b == b'#' {
                    // Skip Python inline comments so ')' inside a comment never truncates the call body
                    while i < bytes.len() && bytes[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                } else if b == b'"' || b == b'\'' {
                    in_q = Some(b);
                } else if b == b'(' {
                    depth += 1;
                } else if b == b')' {
                    depth -= 1;
                    if depth == 0 {
                        bodies.push(code[start..i].to_string());
                        break;
                    }
                }
                i += 1;
            }
            off = start;
        }
        bodies
    };

    for pat in [
        "create_dynamic_frame.from_catalog(",
        "create_dynamic_frame_from_catalog(",
    ] {
        for body in scan_calls(pat) {
            let db = extract_kw_str(&body, "database").unwrap_or_default();
            if let Some(tbl) = extract_kw_str(&body, "table_name") {
                if let Some((edb, sch, etbl)) = split_table_identifier(&tbl) {
                    reads.push((if db.is_empty() { edb } else { db }, sch, etbl));
                }
            }
        }
    }

    for pat in [
        "write_dynamic_frame.from_catalog(",
        "write_dynamic_frame_from_catalog(",
    ] {
        for body in scan_calls(pat) {
            let db = extract_kw_str(&body, "database").unwrap_or_default();
            if let Some(tbl) = extract_kw_str(&body, "table_name") {
                if let Some((edb, sch, etbl)) = split_table_identifier(&tbl) {
                    writes.push((if db.is_empty() { edb } else { db }, sch, etbl));
                }
            }
        }
    }

    for body in scan_calls("setCatalogInfo(") {
        let db = extract_kw_str(&body, "catalogDatabase").unwrap_or_default();
        if let Some(tbl) = extract_kw_str(&body, "catalogTableName") {
            if let Some((edb, sch, etbl)) = split_table_identifier(&tbl) {
                writes.push((if db.is_empty() { edb } else { db }, sch, etbl));
            }
        }
    }

    (reads, writes)
}

/// Returns `true` for shared ETL telemetry / logging / watermark tables (e.g. `run_log`, `etl_log`,
/// `pipeline_log`, `audit_log`, `watermark`) which EVERY notebook writes to and would otherwise act
/// as false super-hubs cross-linking unrelated business notebooks together in E2E lineage!
fn is_etl_telemetry_table(tbl: &str) -> bool {
    let low = tbl.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "run_log"
            | "run_logs"
            | "etl_log"
            | "etl_logs"
            | "etl_run_log"
            | "job_log"
            | "job_run_log"
            | "pipeline_log"
            | "pipeline_logs"
            | "pipeline_run_log"
            | "pipeline_runs"
            | "notebook_log"
            | "notebook_runs"
            | "execution_log"
            | "load_log"
            | "batch_log"
            | "error_log"
            | "process_log"
            | "metadata_log"
            | "run_history"
            | "watermark"
            | "watermarks"
            | "etl_watermark"
            | "etl_watermarks"
            | "control_table"
    )
}

/// Extract Spark session temp view names (`createOrReplaceTempView`, `createTempView`,
/// `createGlobalTempView`, `CREATE [OR REPLACE] TEMP|TEMPORARY VIEW`) so notebook-local
/// in-memory views are NOT falsely materialized as Lakehouse tables!
fn collect_spark_temp_views(code: &str, sql_cells: &[String]) -> HashSet<String> {
    let mut views = HashSet::new();
    for call in [
        "createOrReplaceTempView(",
        "createTempView(",
        "createGlobalTempView(",
        "createOrReplaceGlobalTempView(",
    ] {
        for arg in extract_call_string_args(code, call) {
            let clean = arg.trim().trim_matches(|c| matches!(c, '`' | '"' | '\'')).to_ascii_lowercase();
            if !clean.is_empty() {
                views.insert(clean);
            }
        }
    }
    let mut all_sql = sql_cells.to_vec();
    for s in extract_call_string_args(code, "spark.sql(") {
        all_sql.push(s);
    }
    for sql in all_sql {
        let cleaned = strip_sql_comments(&sql);
        let toks: Vec<&str> = cleaned
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
            .filter(|t| !t.is_empty())
            .collect();
        for i in 0..toks.len() {
            if toks[i].eq_ignore_ascii_case("VIEW")
                && i > 0
                && (toks[i - 1].eq_ignore_ascii_case("TEMP")
                    || toks[i - 1].eq_ignore_ascii_case("TEMPORARY")
                    || (i > 1 && toks[i - 2].eq_ignore_ascii_case("TEMP"))
                    || (i > 1 && toks[i - 2].eq_ignore_ascii_case("TEMPORARY")))
            {
                let mut target_i = i + 1;
                if target_i + 2 < toks.len()
                    && toks[target_i].eq_ignore_ascii_case("IF")
                    && toks[target_i + 1].eq_ignore_ascii_case("NOT")
                    && toks[target_i + 2].eq_ignore_ascii_case("EXISTS")
                {
                    target_i += 3;
                }
                if let Some(raw) = toks.get(target_i) {
                    if let Some((_, _, tbl)) = split_table_identifier(raw) {
                        views.insert(tbl.to_ascii_lowercase());
                    }
                }
            }
        }
    }
    views
}

/// Parse PySpark / Python / Spark SQL / Delta Live Tables / AWS Glue source code.
pub fn parse_python_or_notebook_code(code: &str, extra_sql_cells: &[String]) -> ParsedCodeLineage {
    let expanded_owned = expand_python_string_vars(code);
    let code = expanded_owned.as_str();
    let temp_views = collect_spark_temp_views(code, extra_sql_cells);
    let mut out = ParsedCodeLineage::default();
    let mut seen_reads: HashSet<(String, String, String)> = HashSet::new();
    let mut seen_writes: HashSet<(String, String, String)> = HashSet::new();
    let mut seen_sources: HashSet<(String, String)> = HashSet::new();

    let mut push_read = |db: String, sch: String, tbl: String| {
        if tbl.is_empty() || !is_plausible_ident(&tbl) || tbl.contains('$') || is_etl_telemetry_table(&tbl) {
            return;
        }
        let clean_db = if is_plausible_ident(&db) && !db.contains('$') { db } else { String::new() };
        let clean_sch = if is_plausible_ident(&sch) && !sch.contains('$') { sch } else { String::new() };
        let tlow = tbl.to_ascii_lowercase();
        // Skip notebook-local Spark temp views & bare leading-underscore staging views (`_tmp_*`, `_stg_*`)
        if clean_db.is_empty() && clean_sch.is_empty() && (temp_views.contains(&tlow) || tlow.starts_with('_')) {
            return;
        }
        let k = (clean_db.to_ascii_lowercase(), clean_sch.to_ascii_lowercase(), tlow);
        if seen_reads.insert(k) {
            out.table_reads.push((clean_db, clean_sch, tbl));
        }
    };
    let mut push_write = |db: String, sch: String, tbl: String| {
        if tbl.is_empty() || !is_plausible_ident(&tbl) || tbl.contains('$') || is_etl_telemetry_table(&tbl) {
            return;
        }
        let clean_db = if is_plausible_ident(&db) && !db.contains('$') { db } else { String::new() };
        let clean_sch = if is_plausible_ident(&sch) && !sch.contains('$') { sch } else { String::new() };
        let tlow = tbl.to_ascii_lowercase();
        if clean_db.is_empty() && clean_sch.is_empty() && (temp_views.contains(&tlow) || tlow.starts_with('_')) {
            return;
        }
        let k = (clean_db.to_ascii_lowercase(), clean_sch.to_ascii_lowercase(), tlow);
        if seen_writes.insert(k) {
            out.table_writes.push((clean_db, clean_sch, tbl));
        }
    };
    let mut push_source = |eng: &str, label: String, detail: String| {
        let clean_lbl = label.trim().to_string();
        if clean_lbl.is_empty() {
            return;
        }
        let k = (eng.to_ascii_lowercase(), clean_lbl.to_ascii_lowercase());
        if seen_sources.insert(k) {
            out.source_systems.push((eng.to_string(), clean_lbl, detail));
        }
    };

    // 1. Parse explicit write calls: `.saveAsTable("...")`, `.insertInto("...")`, `.toTable("...")`,
    //    `@dlt.table(name="...")`, `DeltaTable.forName(spark, "...")`, `create_dynamic_frame_from_catalog`,
    //    PLUS any custom SQL/Delta write helper function defined in this notebook (e.g. `_sql_overwrite`, `_sql_merge`)!
    let (glue_reads, glue_writes) = extract_glue_catalog_calls(code);
    for (db, sch, tbl) in glue_reads {
        push_read(db, sch, tbl);
    }
    for (db, sch, tbl) in glue_writes {
        push_write(db, sch, tbl);
    }
    let mut write_calls: Vec<String> = vec![
        "saveAsTable(".to_string(),
        "insertInto(".to_string(),
        "toTable(".to_string(),
        "DeltaTable.forName(".to_string(),
        "dlt.table(".to_string(),
    ];
    for helper in detect_python_write_helpers(code) {
        write_calls.push(format!("{}(", helper));
    }
    for call in &write_calls {
        for arg in extract_call_string_args(code, call) {
            if let Some((db, sch, tbl)) = split_table_identifier(&arg) {
                push_write(db, sch, tbl);
            }
        }
    }

    // 1b. Parse top-level target table constants (`SILVER_TABLE = "schema.tbl"`, `TARGET_TABLE = ...`)
    for (db, sch, tbl) in extract_python_target_table_constants(code) {
        push_write(db, sch, tbl);
    }

    // 1c. Parse multi-entry config-dict medallion mappings (`TABLE_CONFIG`, `OBJECT_CONFIG`)
    let cfg_maps = extract_python_config_mappings(code);
    if cfg_maps.len() >= 2 {
        out.config_entries = cfg_maps;
    } else if let Some(single) = cfg_maps.into_iter().next() {
        if let Some((sdb, ssch, stbl)) = single.source_table {
            push_read(sdb, ssch, stbl);
        }
        if let Some((eng, lbl, det)) = single.source_system {
            push_source(&eng, lbl, det);
        }
        push_write(single.target_table.0, single.target_table.1, single.target_table.2);
    }

    // 2. Parse explicit read calls: `spark.table("...")`, `.table("...")`, `dlt.read("...")`,
    //    `dlt.read_stream("...")`, `create_dynamic_frame.from_catalog(...)`, plus OneLake `.load("...")`
    for call in [
        "spark.table(",
        "spark.read.table(",
        "spark.readStream.table(",
        ").table(",
        "dlt.read(",
        "dlt.read_stream(",
    ] {
        for arg in extract_call_string_args(code, call) {
            if let Some((db, sch, tbl)) = split_table_identifier(&arg) {
                push_read(db, sch, tbl);
            }
        }
    }

    // 2b. Parse explicit OneLake path reads (`.load(".../Tables/...")`, `.delta(...)`, `.parquet(...)`)
    //     and writes (`.save(".../Tables/...")`, `DeltaTable.forPath(spark, ".../Tables/...")`)
    let mut handled_onelake_lits: HashSet<String> = HashSet::new();
    for call in [".load(", ".delta(", ".parquet("] {
        for arg in extract_call_string_args(code, call) {
            if let Some((db, sch, tbl)) = parse_onelake_table_path(&arg) {
                handled_onelake_lits.insert(arg.trim().to_ascii_lowercase());
                push_read(db, sch, tbl);
            }
        }
    }
    for call in [".save(", "DeltaTable.forPath("] {
        for arg in extract_call_string_args(code, call) {
            if let Some((db, sch, tbl)) = parse_onelake_table_path(&arg) {
                handled_onelake_lits.insert(arg.trim().to_ascii_lowercase());
                push_write(db, sch, tbl);
            }
        }
    }

    // 3. Parse embedded Spark SQL strings (`spark.sql("...")`, `spark.sql("""...""")`) + %%sql magic cells
    let mut sql_snippets: Vec<String> = extra_sql_cells.to_vec();
    for s in extract_call_string_args(code, "spark.sql(") {
        sql_snippets.push(s);
    }
    for sql in &sql_snippets {
        let parsed_sql = parse_sql_script_lineage(sql);
        for (d, s, t) in parsed_sql.table_reads {
            push_read(d, s, t);
        }
        for (d, s, t) in parsed_sql.table_writes {
            push_write(d, s, t);
        }
        for (e, l, det) in parsed_sql.source_systems {
            push_source(&e, l, det);
        }
    }

    // 4. Parse cloud storage, OneLake Tables, JDBC, SFTP, and REST API endpoints inside string literals
    for lit in extract_all_quoted_literals(code) {
        let t = lit.trim();
        let low = t.to_ascii_lowercase();
        if t.len() < 5 {
            continue;
        }
        if low.starts_with("abfss://") || low.starts_with("wasbs://") {
            let safe = sanitize_endpoint_for_display(t);
            // Detect Fabric OneLake `.../<Lakehouse>.Lakehouse/Tables/<schema>/<table>` or `Tables/<table>`
            if let Some((lh_db, sch, tbl)) = parse_onelake_table_path(t) {
                if !handled_onelake_lits.contains(&low) {
                    if infer_onelake_literal_is_write(code, t) {
                        push_write(lh_db, sch, tbl);
                    } else {
                        push_read(lh_db, sch, tbl);
                    }
                }
                continue;
            }
            push_source("adls", short_uri_label(&safe, "ADLS / OneLake"), safe);
        } else if low.starts_with("tables/") {
            // Relative Microsoft Fabric Lakehouse OneLake path (`Tables/<schema>/<table>` or `Tables/<table>`)
            if let Some((lh_db, sch, tbl)) = parse_onelake_table_path(t) {
                if !handled_onelake_lits.contains(&low) {
                    if infer_onelake_literal_is_write(code, t) {
                        push_write(lh_db, sch, tbl);
                    } else {
                        push_read(lh_db, sch, tbl);
                    }
                }
            }
        } else if low.starts_with("s3://") || low.starts_with("s3a://") || low.starts_with("s3n://") {
            let safe = sanitize_endpoint_for_display(t);
            push_source("s3", short_uri_label(&safe, "Amazon S3"), safe);
        } else if low.starts_with("gs://") {
            let safe = sanitize_endpoint_for_display(t);
            push_source("gcs", short_uri_label(&safe, "Google Cloud Storage"), safe);
        } else if low.starts_with("jdbc:") {
            let safe = sanitize_endpoint_for_display(t);
            let label = jdbc_label(&safe);
            push_source("jdbc", label, safe);
        } else if low.starts_with("sftp://") || low.starts_with("ftp://") {
            let safe = sanitize_endpoint_for_display(t);
            push_source("sftp", short_uri_label(&safe, "SFTP"), safe);
        } else if (low.starts_with("https://") || low.starts_with("http://"))
            && !low.contains("localhost")
            && !low.contains("127.0.0.1")
            && !low.contains("schemas.microsoft.com")
            && !low.contains("w3.org")
            && !low.contains("example.com")
        {
            let safe = sanitize_endpoint_for_display(t);
            let host = extract_url_host(&safe);
            if !host.is_empty() {
                let eng = infer_saas_engine(&host);
                push_source(eng, host, safe);
            }
        }
    }

    // 5. Detect notebook-to-notebook chaining (`mssparkutils.notebook.run("...")`, `notebookutils.notebook.run`, `dbutils.notebook.run`)
    for call in [
        "notebook.run(",
        "runMultiple(",
    ] {
        for arg in extract_call_string_args(code, call) {
            let clean = arg.trim().rsplit('/').next().unwrap_or(&arg).trim().to_string();
            if !clean.is_empty() && !out.called_artifacts.contains(&clean) {
                out.called_artifacts.push(clean);
            }
        }
    }

    // Drop self-reads on tables this notebook itself writes (incremental MERGE / Delta upsert)
    // so notebooks flow cleanly left -> right into their target tables without 2-cycles!
    if !out.table_writes.is_empty() && !out.table_reads.is_empty() {
        let written_tbls: HashSet<String> = out
            .table_writes
            .iter()
            .map(|(_, _, t)| t.to_ascii_lowercase())
            .collect();
        out.table_reads
            .retain(|(_, _, t)| !written_tbls.contains(&t.to_ascii_lowercase()));
    }

    out
}

/// Parse SQL DDL/DML/Stored Procedure/Function/Task/Dynamic Table/Materialized View/dbt `.sql` script.
pub fn parse_sql_script_lineage(sql: &str) -> ParsedCodeLineage {
    let mut out = ParsedCodeLineage::default();
    let mut seen_reads: HashSet<(String, String, String)> = HashSet::new();
    let mut seen_writes: HashSet<(String, String, String)> = HashSet::new();
    let mut seen_sources: HashSet<(String, String)> = HashSet::new();

    let mut push_read = |db: String, sch: String, tbl: String| {
        if tbl.is_empty() || !is_plausible_ident(&tbl) || tbl.contains('$') || is_etl_telemetry_table(&tbl) {
            return;
        }
        let clean_db = if is_plausible_ident(&db) && !db.contains('$') { db } else { String::new() };
        let clean_sch = if is_plausible_ident(&sch) && !sch.contains('$') { sch } else { String::new() };
        let tlow = tbl.to_ascii_lowercase();
        if clean_db.is_empty() && clean_sch.is_empty() && tlow.starts_with('_') {
            return;
        }
        let k = (clean_db.to_ascii_lowercase(), clean_sch.to_ascii_lowercase(), tlow);
        if seen_reads.insert(k) {
            out.table_reads.push((clean_db, clean_sch, tbl));
        }
    };
    let mut push_write = |db: String, sch: String, tbl: String| {
        if tbl.is_empty() || !is_plausible_ident(&tbl) || tbl.contains('$') || is_etl_telemetry_table(&tbl) {
            return;
        }
        let clean_db = if is_plausible_ident(&db) && !db.contains('$') { db } else { String::new() };
        let clean_sch = if is_plausible_ident(&sch) && !sch.contains('$') { sch } else { String::new() };
        let tlow = tbl.to_ascii_lowercase();
        if clean_db.is_empty() && clean_sch.is_empty() && tlow.starts_with('_') {
            return;
        }
        let k = (clean_db.to_ascii_lowercase(), clean_sch.to_ascii_lowercase(), tlow);
        if seen_writes.insert(k) {
            out.table_writes.push((clean_db, clean_sch, tbl));
        }
    };
    let mut push_source = |eng: &str, label: String, detail: String| {
        let clean = label.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let k = (eng.to_ascii_lowercase(), clean.to_ascii_lowercase());
        if seen_sources.insert(k) {
            out.source_systems.push((eng.to_string(), clean, detail));
        }
    };

    // 1. dbt Jinja macros: `{{ ref('model_name') }}` & `{{ source('src_name', 'table_name') }}`
    for arg in extract_call_string_args(sql, "ref(") {
        if let Some((db, sch, tbl)) = split_table_identifier(&arg) {
            push_read(db, sch, tbl);
        }
    }
    for (src_name, tbl_name) in extract_dbt_source_calls(sql) {
        push_read(String::new(), src_name.clone(), tbl_name.clone());
        push_source("dbt_source", format!("{}.{}", src_name, tbl_name), format!("dbt source('{}', '{}')", src_name, tbl_name));
    }

    // 2. SQL FROM / JOIN reads (already strips comments & excludes CTEs!)
    for (db, sch, tbl) in extract_qualified_sql_table_refs(sql) {
        push_read(db, sch, tbl);
    }

    // 3. SQL writes: INSERT [OVERWRITE] INTO, MERGE INTO, CREATE [OR REPLACE] [TEMP] [MATERIALIZED] [DYNAMIC] TABLE/VIEW,
    //    SELECT ... INTO <tbl>, COPY INTO <tbl>, UPDATE <tbl>
    let cleaned = strip_sql_comments(sql);
    let tokens: Vec<&str> = cleaned
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
        .filter(|t| !t.is_empty())
        .collect();
    for i in 0..tokens.len() {
        let up = tokens[i].to_ascii_uppercase();
        if up == "INTO" && i > 0 {
            let prev = tokens[i - 1].to_ascii_uppercase();
            if matches!(prev.as_str(), "INSERT" | "OVERWRITE" | "MERGE" | "COPY") {
                if let Some(next) = tokens.get(i + 1) {
                    if let Some((db, sch, tbl)) = split_table_identifier(next) {
                        push_write(db, sch, tbl);
                    }
                }
            }
        } else if (up == "TABLE" || up == "VIEW") && i > 0 {
            let prev_window: Vec<String> = tokens[i.saturating_sub(4)..i]
                .iter()
                .map(|s| s.to_ascii_uppercase())
                .collect();
            if prev_window.iter().any(|w| w == "CREATE" || w == "ALTER") {
                // Skip optional `IF NOT EXISTS`
                let mut target_idx = i + 1;
                if tokens.get(target_idx).map(|s| s.eq_ignore_ascii_case("IF")).unwrap_or(false)
                    && tokens.get(target_idx + 1).map(|s| s.eq_ignore_ascii_case("NOT")).unwrap_or(false)
                    && tokens.get(target_idx + 2).map(|s| s.eq_ignore_ascii_case("EXISTS")).unwrap_or(false)
                {
                    target_idx += 3;
                }
                if let Some(next) = tokens.get(target_idx) {
                    if let Some((db, sch, tbl)) = split_table_identifier(next) {
                        push_write(db, sch, tbl);
                    }
                }
            }
        }
    }

    // 4. 4-part SQL Server Linked Server references (`[LinkedSrv].[Db].[Schema].[Table]`) & `OPENQUERY(LinkedSrv, ...)`
    for tok in &tokens {
        let parts: Vec<&str> = tok
            .split('.')
            .map(|p| p.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`')))
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() == 4 && parts.iter().all(|p| is_plausible_ident(p)) {
            push_source(
                "linked_server",
                format!("{} ({})", parts[0], parts[1]),
                format!("Linked Server: {}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3]),
            );
        }
    }
    for call in ["OPENQUERY(", "OPENROWSET("] {
        for arg in extract_call_string_args(sql, call) {
            let safe = sanitize_endpoint_for_display(&arg);
            push_source("sql_external", short_uri_label(&safe, "External SQL"), safe);
        }
    }

    // 5. DuckDB / Trino / Snowflake / ClickHouse external file & cloud functions inside SQL
    for call in [
        "read_parquet(",
        "read_csv(",
        "read_csv_auto(",
        "read_json(",
        "read_json_auto(",
        "iceberg_scan(",
        "delta_scan(",
        "s3(",
        "url(",
        "postgresql(",
        "mysql(",
    ] {
        for arg in extract_call_string_args(sql, call) {
            let safe = sanitize_endpoint_for_display(&arg);
            let eng = if safe.to_ascii_lowercase().starts_with("s3://") {
                "s3"
            } else if safe.to_ascii_lowercase().starts_with("http") {
                "rest_api"
            } else if call.starts_with("postgresql") {
                "postgres"
            } else if call.starts_with("mysql") {
                "mysql"
            } else {
                "file"
            };
            push_source(eng, short_uri_label(&safe, call.trim_end_matches('(')), safe);
        }
    }

    // 6. Cloud storage URIs & Snowflake `@STAGE_NAME` external stages
    for lit in extract_all_quoted_literals(sql) {
        let low = lit.trim().to_ascii_lowercase();
        if low.starts_with("s3://") || low.starts_with("s3a://") {
            let safe = sanitize_endpoint_for_display(&lit);
            push_source("s3", short_uri_label(&safe, "Amazon S3"), safe);
        } else if low.starts_with("abfss://") || low.starts_with("azure://") || low.starts_with("wasbs://") {
            let safe = sanitize_endpoint_for_display(&lit);
            push_source("adls", short_uri_label(&safe, "Azure Storage"), safe);
        } else if low.starts_with("gs://") || low.starts_with("gcs://") {
            let safe = sanitize_endpoint_for_display(&lit);
            push_source("gcs", short_uri_label(&safe, "Google Cloud Storage"), safe);
        }
    }

    // Remove self-writes from reads so `CREATE VIEW x AS SELECT ...` doesn't create self-loops
    let write_set: HashSet<(String, String, String)> = out
        .table_writes
        .iter()
        .map(|(d, s, t)| (d.to_ascii_lowercase(), s.to_ascii_lowercase(), t.to_ascii_lowercase()))
        .collect();
    out.table_reads.retain(|(d, s, t)| {
        !write_set.contains(&(d.to_ascii_lowercase(), s.to_ascii_lowercase(), t.to_ascii_lowercase()))
    });

    out
}

/// Parse a Microsoft Fabric Data Pipeline JSON definition (`pipeline-content.json`) into
/// source systems, pipeline node, called notebooks/procs, and sink SQL tables!
pub fn parse_fabric_pipeline_json(
    pipeline_name: &str,
    json_text: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let Ok(root) = serde_json::from_str::<Value>(json_text) else {
        return (nodes, edges);
    };
    let pipe_id = format!("code:fabric_pipeline:{}", slug_id(pipeline_name));
    let mut activity_summaries = Vec::new();

    let activities = root
        .pointer("/properties/activities")
        .and_then(|v| v.as_array())
        .or_else(|| root.get("activities").and_then(|v| v.as_array()));

    if let Some(acts) = activities {
        for act in acts {
            let aname = act.get("name").and_then(|v| v.as_str()).unwrap_or("Activity");
            let atype = act.get("type").and_then(|v| v.as_str()).unwrap_or("");
            activity_summaries.push(format!("{} ({})", aname, atype));

            match atype {
                "Copy" => {
                    let src_type = act
                        .pointer("/typeProperties/source/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("ExternalSource");
                    let src_table = act
                        .pointer("/typeProperties/source/datasetSettings/typeProperties/table")
                        .or_else(|| act.pointer("/typeProperties/source/datasetSettings/typeProperties/tableName"))
                        .or_else(|| act.pointer("/typeProperties/source/sqlReaderQuery"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let src_label = if !src_table.is_empty() && src_table.len() <= 64 {
                        format!("{} · {}", src_type.trim_end_matches("Source"), src_table)
                    } else {
                        src_type.trim_end_matches("Source").to_string()
                    };
                    let src_id = format!("src:fabric_copy:{}", slug_id(&src_label));
                    nodes.push(ExternalUpstreamNode {
                        id: src_id.clone(),
                        stage: "source_system".to_string(),
                        label: src_label.clone(),
                        subtitle: format!("PIPELINE SOURCE · {}", src_type),
                        engine: "fabric".to_string(),
                        detail_code: format!("-- Fabric Pipeline Copy Source\n-- Activity: {}\n-- Type: {}\n-- Source: {}", aname, src_type, src_table),
                        description: String::new(),
                        metadata: vec![format!("Activity: {}", aname), format!("Connector: {}", src_type)],
                    });
                    edges.push(ExternalUpstreamEdge {
                        from_id: src_id,
                        to_id: pipe_id.clone(),
                        target_db: String::new(),
                        target_schema: String::new(),
                        target_table: String::new(),
                        edge_type: "source_to_code".to_string(),
                        label: "Copy source".to_string(),
                    });

                    let sink_tbl = act
                        .pointer("/typeProperties/sink/datasetSettings/typeProperties/table")
                        .or_else(|| act.pointer("/typeProperties/sink/datasetSettings/typeProperties/tableName"))
                        .or_else(|| act.pointer("/typeProperties/sink/tableName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let sink_sch = act
                        .pointer("/typeProperties/sink/datasetSettings/typeProperties/schema")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !sink_tbl.is_empty() {
                        edges.push(ExternalUpstreamEdge {
                            from_id: pipe_id.clone(),
                            to_id: String::new(),
                            target_db: String::new(),
                            target_schema: sink_sch.to_string(),
                            target_table: sink_tbl.to_string(),
                            edge_type: "code_writes_table".to_string(),
                            label: "Copy sink".to_string(),
                        });
                    }
                }
                "TridentNotebook" | "SynapseNotebook" => {
                    let nb_name = act
                        .pointer("/typeProperties/notebookId")
                        .or_else(|| act.pointer("/typeProperties/notebook/referenceName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(aname);
                    let nb_id = format!("code:fabric_notebook:{}", slug_id(nb_name));
                    edges.push(ExternalUpstreamEdge {
                        from_id: pipe_id.clone(),
                        to_id: nb_id,
                        target_db: String::new(),
                        target_schema: String::new(),
                        target_table: String::new(),
                        edge_type: "code_calls_code".to_string(),
                        label: "runs notebook".to_string(),
                    });
                }
                "WebActivity" | "WebHook" => {
                    if let Some(url) = act.pointer("/typeProperties/url").and_then(|v| v.as_str()) {
                        let safe = sanitize_endpoint_for_display(url);
                        let host = extract_url_host(&safe);
                        if !host.is_empty() {
                            let src_id = format!("src:web:{}", slug_id(&host));
                            nodes.push(ExternalUpstreamNode {
                                id: src_id.clone(),
                                stage: "source_system".to_string(),
                                label: host.clone(),
                                subtitle: "REST API · WebActivity".to_string(),
                                engine: infer_saas_engine(&host).to_string(),
                                detail_code: format!("-- Fabric WebActivity '{}'\n-- Endpoint: {}", aname, safe),
                                description: String::new(),
                                metadata: vec![format!("Activity: {}", aname)],
                            });
                            edges.push(ExternalUpstreamEdge {
                                from_id: src_id,
                                to_id: pipe_id.clone(),
                                target_db: String::new(),
                                target_schema: String::new(),
                                target_table: String::new(),
                                edge_type: "source_to_code".to_string(),
                                label: "REST API".to_string(),
                            });
                        }
                    }
                }
                "SqlServerStoredProcedure" => {
                    if let Some(sp) = act
                        .pointer("/typeProperties/storedProcedureName")
                        .and_then(|v| v.as_str())
                    {
                        if let Some((db, sch, tbl)) = split_table_identifier(sp) {
                            edges.push(ExternalUpstreamEdge {
                                from_id: pipe_id.clone(),
                                to_id: String::new(),
                                target_db: db,
                                target_schema: sch,
                                target_table: tbl,
                                edge_type: "code_writes_table".to_string(),
                                label: "executes proc".to_string(),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Redact sensitive keys (headers, passwords, tokens, secrets, auth) from pipeline JSON before preview
    let redacted_preview: String = match serde_json::from_str::<serde_json::Value>(json_text) {
        Ok(mut v) => {
            fn redact_json_secrets(val: &mut serde_json::Value) {
                match val {
                    serde_json::Value::Object(map) => {
                        for (k, v) in map.iter_mut() {
                            let kl = k.to_ascii_lowercase();
                            if kl.contains("secret")
                                || kl.contains("password")
                                || kl.contains("token")
                                || kl.contains("apikey")
                                || kl.contains("api_key")
                                || kl.contains("authorization")
                                || kl.contains("credential")
                                || kl == "headers"
                                || kl == "authentication"
                            {
                                *v = serde_json::Value::String("[REDACTED]".to_string());
                            } else {
                                redact_json_secrets(v);
                            }
                        }
                    }
                    serde_json::Value::Array(arr) => {
                        for item in arr.iter_mut() {
                            redact_json_secrets(item);
                        }
                    }
                    _ => {}
                }
            }
            redact_json_secrets(&mut v);
            serde_json::to_string_pretty(&v)
                .unwrap_or_default()
                .chars()
                .take(6000)
                .collect()
        }
        Err(_) => String::new(),
    };

    nodes.push(ExternalUpstreamNode {
        id: pipe_id,
        stage: "upstream_code".to_string(),
        label: pipeline_name.to_string(),
        subtitle: format!("FABRIC DATA PIPELINE · {} activities", activity_summaries.len()),
        engine: "fabric".to_string(),
        detail_code: redacted_preview,
        description: String::new(),
        metadata: activity_summaries.into_iter().take(20).collect(),
    });

    (nodes, edges)
}

/// Convert a `ParsedCodeLineage` artifact (Notebook, Python ETL, dbt Model, Stored Proc, Glue Job, Task)
/// into `ExternalUpstreamNode` + `ExternalUpstreamEdge` items ready for `build_e2e_lineage_full`.
pub fn materialize_code_lineage(
    code_node_id: String,
    label: String,
    subtitle: String,
    engine: String,
    code_snippet: String,
    parsed: ParsedCodeLineage,
    default_db: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    // For multi-table metadata-driven notebooks (`TABLE_CONFIG` / `OBJECT_CONFIG` with >= 2 paired mappings),
    // materialize an isolated virtual task node per config entry so tracing one table NEVER cross-contaminates
    // with the other 19 tables in the same config dictionary!
    if parsed.config_entries.len() >= 2 {
        let preview_snip: String = code_snippet.chars().take(12_000).collect();
        for entry in parsed.config_entries {
            let entry_nid = format!("{}:{}", code_node_id, slug_id(&entry.entry_key));
            let entry_lbl = format!("{} [{}]", label, entry.target_table.2);
            nodes.push(ExternalUpstreamNode {
                id: entry_nid.clone(),
                stage: "upstream_code".to_string(),
                label: entry_lbl,
                subtitle: subtitle.clone(),
                engine: engine.clone(),
                detail_code: preview_snip.clone(),
                description: String::new(),
                metadata: vec![
                    format!("Parameterized Notebook: {}", label),
                    format!("Target Table: {}", entry.target_table.2),
                ],
            });
            if let Some((src_eng, src_lbl, src_det)) = entry.source_system {
                let sid = format!("src:{}:{}", slug_id(&src_eng), slug_id(&src_lbl));
                nodes.push(ExternalUpstreamNode {
                    id: sid.clone(),
                    stage: "source_system".to_string(),
                    label: src_lbl,
                    subtitle: format!("SOURCE SYSTEM · {}", src_eng.to_uppercase()),
                    engine: src_eng,
                    detail_code: src_det,
                    description: String::new(),
                    metadata: vec!["Discovered in metadata-driven notebook config".to_string()],
                });
                edges.push(ExternalUpstreamEdge {
                    from_id: sid,
                    to_id: entry_nid.clone(),
                    target_db: String::new(),
                    target_schema: String::new(),
                    target_table: String::new(),
                    edge_type: "source_to_code".to_string(),
                    label: "ingests".to_string(),
                });
            }
            if let Some((sdb, ssch, stbl)) = entry.source_table {
                edges.push(ExternalUpstreamEdge {
                    from_id: String::new(),
                    to_id: entry_nid.clone(),
                    target_db: sdb,
                    target_schema: ssch,
                    target_table: stbl,
                    edge_type: "code_reads_table".to_string(),
                    label: "reads".to_string(),
                });
            }
            let tdb = if entry.target_table.0.is_empty() {
                default_db.to_string()
            } else {
                entry.target_table.0
            };
            edges.push(ExternalUpstreamEdge {
                from_id: entry_nid,
                to_id: String::new(),
                target_db: tdb,
                target_schema: entry.target_table.1,
                target_table: entry.target_table.2,
                edge_type: "code_writes_table".to_string(),
                label: "materializes".to_string(),
            });
        }
        return (nodes, edges);
    }

    let mut meta = Vec::new();
    if !parsed.source_systems.is_empty() {
        meta.push(format!("External Sources: {}", parsed.source_systems.len()));
    }
    if !parsed.table_reads.is_empty() {
        meta.push(format!("Tables Read: {}", parsed.table_reads.len()));
    }
    if !parsed.table_writes.is_empty() {
        meta.push(format!("Tables Written: {}", parsed.table_writes.len()));
    }

    nodes.push(ExternalUpstreamNode {
        id: code_node_id.clone(),
        stage: "upstream_code".to_string(),
        label,
        subtitle,
        engine: engine.clone(),
        detail_code: code_snippet.chars().take(12_000).collect(),
        description: String::new(),
        metadata: meta,
    });

    for (src_eng, src_lbl, src_detail) in parsed.source_systems {
        let sid = format!("src:{}:{}", slug_id(&src_eng), slug_id(&src_lbl));
        nodes.push(ExternalUpstreamNode {
            id: sid.clone(),
            stage: "source_system".to_string(),
            label: src_lbl,
            subtitle: format!("SOURCE SYSTEM · {}", src_eng.to_uppercase()),
            engine: src_eng,
            detail_code: src_detail,
            description: String::new(),
            metadata: vec!["Discovered in upstream code".to_string()],
        });
        edges.push(ExternalUpstreamEdge {
            from_id: sid,
            to_id: code_node_id.clone(),
            target_db: String::new(),
            target_schema: String::new(),
            target_table: String::new(),
            edge_type: "source_to_code".to_string(),
            label: "ingests".to_string(),
        });
    }

    for (db, sch, tbl) in parsed.table_reads {
        let eff_db = if db.is_empty() { default_db.to_string() } else { db };
        edges.push(ExternalUpstreamEdge {
            from_id: String::new(),
            to_id: code_node_id.clone(),
            target_db: eff_db,
            target_schema: sch,
            target_table: tbl,
            edge_type: "code_reads_table".to_string(),
            label: "reads".to_string(),
        });
    }

    for (db, sch, tbl) in parsed.table_writes {
        let eff_db = if db.is_empty() { default_db.to_string() } else { db };
        edges.push(ExternalUpstreamEdge {
            from_id: code_node_id.clone(),
            to_id: String::new(),
            target_db: eff_db,
            target_schema: sch,
            target_table: tbl,
            edge_type: "code_writes_table".to_string(),
            label: "materializes".to_string(),
        });
    }

    (nodes, edges)
}

/// Parse a compiled dbt `target/manifest.json` (v4–v12) into exact compiled lineage nodes & edges,
/// resolving every Jinja macro, dynamic loop, `ref()`, and `source()` with 100% precision.
pub fn parse_dbt_manifest_json(
    json_text: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<ExternalColumnLineageEdge>) {
    let mut nodes: Vec<ExternalUpstreamNode> = Vec::new();
    let mut edges: Vec<ExternalUpstreamEdge> = Vec::new();
    let col_edges: Vec<ExternalColumnLineageEdge> = Vec::new();

    let Ok(root) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return (nodes, edges, col_edges);
    };
    let manifest_nodes = root.get("nodes").and_then(|v| v.as_object());
    let manifest_sources = root.get("sources").and_then(|v| v.as_object());
    if manifest_nodes.is_none() && manifest_sources.is_none() {
        return (nodes, edges, col_edges);
    }

    // Map dbt unique_id -> (database, schema, table_name, is_source, source_name)
    let mut id_to_table: std::collections::HashMap<String, (String, String, String, bool, String)> =
        std::collections::HashMap::new();

    if let Some(srcs) = manifest_sources {
        for (uid, sv) in srcs {
            let db = sv.get("database").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let sch = sv.get("schema").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let tbl = sv
                .get("identifier")
                .or_else(|| sv.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let src_name = sv.get("source_name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if !tbl.is_empty() {
                id_to_table.insert(uid.clone(), (db, sch, tbl, true, src_name));
            }
        }
    }

    if let Some(mnodes) = manifest_nodes {
        let model_entries: Vec<(&String, &serde_json::Value)> = mnodes
            .iter()
            .filter(|(_, nv)| {
                let rtype = nv.get("resource_type").and_then(|v| v.as_str()).unwrap_or("");
                matches!(rtype, "model" | "seed" | "snapshot")
            })
            .take(1500)
            .collect();
        for (uid, nv) in &model_entries {
            let db = nv.get("database").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let sch = nv.get("schema").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let tbl = nv
                .get("alias")
                .or_else(|| nv.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !tbl.is_empty() {
                id_to_table.insert((*uid).clone(), (db, sch, tbl, false, String::new()));
            }
        }

        let mut seen_src_nodes: HashSet<String> = HashSet::new();
        for (uid, nv) in &model_entries {
            let rtype = nv.get("resource_type").and_then(|v| v.as_str()).unwrap_or("");
            let name = nv.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            if name.is_empty() {
                continue;
            }
            let Some((tdb, tsch, ttbl, _, _)) = id_to_table.get(uid.as_str()).cloned() else {
                continue;
            };
            let mat = nv
                .pointer("/config/materialized")
                .and_then(|v| v.as_str())
                .unwrap_or(rtype);
            let rel_path = nv
                .get("original_file_path")
                .and_then(|v| v.as_str())
                .unwrap_or(name);
            let desc = nv
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let sql_code = nv
                .get("compiled_code")
                .or_else(|| nv.get("compiled_sql"))
                .or_else(|| nv.get("raw_code"))
                .or_else(|| nv.get("raw_sql"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(8000)
                .collect::<String>();

            let code_nid = format!("code:dbt_manifest:{}", slug_id(uid));
            nodes.push(ExternalUpstreamNode {
                id: code_nid.clone(),
                stage: "upstream_code".to_string(),
                label: name.to_string(),
                subtitle: format!("DBT {} · {}", mat.to_uppercase(), rel_path),
                engine: "dbt".to_string(),
                detail_code: sql_code,
                description: desc,
                metadata: vec![
                    "Verified via Runtime Catalog (dbt manifest.json)".to_string(),
                    format!("Materialized: {}", mat),
                    format!("Target: {}{}{}", if tdb.is_empty() { String::new() } else { format!("{}.", tdb) }, if tsch.is_empty() { String::new() } else { format!("{}.", tsch) }, ttbl),
                ],
            });

            // Writes target table/view
            edges.push(ExternalUpstreamEdge {
                from_id: code_nid.clone(),
                to_id: String::new(),
                target_db: tdb,
                target_schema: tsch,
                target_table: ttbl,
                edge_type: "code_writes_table".to_string(),
                label: format!("dbt {}", mat),
            });

            // Reads every compiled upstream dependency from `depends_on.nodes`
            if let Some(deps) = nv.pointer("/depends_on/nodes").and_then(|v| v.as_array()) {
                for dep in deps {
                    let Some(dep_uid) = dep.as_str() else { continue };
                    if let Some((sdb, ssch, stbl, is_src, src_name)) = id_to_table.get(dep_uid) {
                        edges.push(ExternalUpstreamEdge {
                            from_id: String::new(),
                            to_id: code_nid.clone(),
                            target_db: sdb.clone(),
                            target_schema: ssch.clone(),
                            target_table: stbl.clone(),
                            edge_type: "code_reads_table".to_string(),
                            label: if *is_src { "dbt source".to_string() } else { "dbt ref".to_string() },
                        });
                        if *is_src && !src_name.is_empty() {
                            let src_lbl = format!("{}.{}", src_name, stbl);
                            let sid = format!("src:dbt_source:{}", slug_id(&src_lbl));
                            if seen_src_nodes.insert(sid.clone()) {
                                nodes.push(ExternalUpstreamNode {
                                    id: sid.clone(),
                                    stage: "source_system".to_string(),
                                    label: src_lbl,
                                    subtitle: "DBT SOURCE · MANIFEST".to_string(),
                                    engine: "dbt_source".to_string(),
                                    detail_code: format!("dbt source('{}', '{}')", src_name, stbl),
                                    description: String::new(),
                                    metadata: vec!["Verified via Runtime Catalog (dbt manifest.json)".to_string()],
                                });
                            }
                            edges.push(ExternalUpstreamEdge {
                                from_id: sid,
                                to_id: code_nid.clone(),
                                target_db: String::new(),
                                target_schema: String::new(),
                                target_table: String::new(),
                                edge_type: "source_to_code".to_string(),
                                label: "source".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }

    (nodes, edges, col_edges)
}

/// Parse OpenLineage `RunEvent` JSON (single event object, JSON array, or NDJSON lines written by
/// Spark / Fabric OpenLineage listener) into exact runtime table & column lineage edges.
pub fn parse_openlineage_events_json(
    json_text: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<ExternalColumnLineageEdge>) {
    let mut nodes: Vec<ExternalUpstreamNode> = Vec::new();
    let mut edges: Vec<ExternalUpstreamEdge> = Vec::new();
    let mut col_edges: Vec<ExternalColumnLineageEdge> = Vec::new();
    let mut seen_jobs: HashSet<String> = HashSet::new();
    let mut seen_edges: HashSet<String> = HashSet::new();
    let mut seen_cols: HashSet<String> = HashSet::new();

    let mut events: Vec<serde_json::Value> = Vec::new();
    let trimmed = json_text.trim();
    if trimmed.is_empty() {
        return (nodes, edges, col_edges);
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(arr) = v.as_array() {
            events.extend(arr.iter().take(500).cloned());
        } else if v.is_object() {
            events.push(v);
        }
    } else {
        for line in trimmed.lines().take(500) {
            let lt = line.trim();
            if lt.starts_with('{') {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(lt) {
                    events.push(v);
                }
            }
        }
    }

    let parse_ol_dataset = |ds: &serde_json::Value| -> Option<(String, String, String)> {
        let raw_name = ds.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        if raw_name.is_empty() {
            return None;
        }
        // Handle OneLake / abfss paths inside OpenLineage dataset names first
        if let Some(ol) = parse_onelake_table_path(raw_name) {
            return Some(ol);
        }
        let cleaned = raw_name.trim_start_matches('/').replace('/', ".");
        split_table_identifier(&cleaned)
    };

    for ev in &events {
        let Some(job) = ev.get("job").and_then(|v| v.as_object()) else {
            continue;
        };
        let job_name = job.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let job_ns = job.get("namespace").and_then(|v| v.as_str()).unwrap_or("openlineage").trim();
        if job_name.is_empty() {
            continue;
        }
        let inputs = ev.get("inputs").and_then(|v| v.as_array());
        let outputs = ev.get("outputs").and_then(|v| v.as_array());
        if inputs.map(|a| a.is_empty()).unwrap_or(true) && outputs.map(|a| a.is_empty()).unwrap_or(true) {
            continue;
        }

        let job_nid = format!("code:openlineage:{}", slug_id(&format!("{}:{}", job_ns, job_name)));
        if seen_jobs.insert(job_nid.clone()) {
            let short_lbl = job_name.rsplit('/').next().unwrap_or(job_name).to_string();
            nodes.push(ExternalUpstreamNode {
                id: job_nid.clone(),
                stage: "upstream_code".to_string(),
                label: short_lbl,
                subtitle: format!("OPENLINEAGE JOB · {}", sanitize_endpoint_for_display(job_ns)),
                engine: "spark".to_string(),
                detail_code: format!("-- OpenLineage Runtime Event\n-- Namespace: {}\n-- Job: {}", sanitize_endpoint_for_display(job_ns), job_name),
                description: String::new(),
                metadata: vec!["Verified via Runtime Catalog (OpenLineage)".to_string()],
            });
        }

        if let Some(in_arr) = inputs {
            for ds in in_arr {
                if let Some((db, sch, tbl)) = parse_ol_dataset(ds) {
                    if is_etl_telemetry_table(&tbl) {
                        continue;
                    }
                    let ek = format!("r:{}:{}:{}:{}", job_nid, db, sch, tbl).to_ascii_lowercase();
                    if seen_edges.insert(ek) {
                        edges.push(ExternalUpstreamEdge {
                            from_id: String::new(),
                            to_id: job_nid.clone(),
                            target_db: db,
                            target_schema: sch,
                            target_table: tbl,
                            edge_type: "code_reads_table".to_string(),
                            label: "runtime read".to_string(),
                        });
                    }
                }
            }
        }

        if let Some(out_arr) = outputs {
            for ds in out_arr {
                if let Some((tdb, tsch, ttbl)) = parse_ol_dataset(ds) {
                    if is_etl_telemetry_table(&ttbl) {
                        continue;
                    }
                    let ek = format!("w:{}:{}:{}:{}", job_nid, tdb, tsch, ttbl).to_ascii_lowercase();
                    if seen_edges.insert(ek) {
                        edges.push(ExternalUpstreamEdge {
                            from_id: job_nid.clone(),
                            to_id: String::new(),
                            target_db: tdb.clone(),
                            target_schema: tsch.clone(),
                            target_table: ttbl.clone(),
                            edge_type: "code_writes_table".to_string(),
                            label: "runtime write".to_string(),
                        });
                    }

                    // Extract standard OpenLineage `facets.columnLineage.fields`
                    if let Some(fields) = ds.pointer("/facets/columnLineage/fields").and_then(|v| v.as_object()) {
                        for (tgt_col, fval) in fields {
                            let transform = fval
                                .get("transformationDescription")
                                .and_then(|v| v.as_str())
                                .unwrap_or("runtime")
                                .to_string();
                            if let Some(in_fields) = fval.get("inputFields").and_then(|v| v.as_array()) {
                                for inf in in_fields {
                                    let src_ds_name = inf.get("name").and_then(|v| v.as_str()).unwrap_or("");
                                    let src_col = inf.get("field").and_then(|v| v.as_str()).unwrap_or("").trim();
                                    if src_col.is_empty() {
                                        continue;
                                    }
                                    let cleaned = src_ds_name.trim_start_matches('/').replace('/', ".");
                                    if let Some((sdb, ssch, stbl)) =
                                        parse_onelake_table_path(src_ds_name).or_else(|| split_table_identifier(&cleaned))
                                    {
                                        let ck = format!(
                                            "{}.{}.{}.{}->{}.{}.{}.{}",
                                            sdb, ssch, stbl, src_col, tdb, tsch, ttbl, tgt_col
                                        )
                                        .to_ascii_lowercase();
                                        if seen_cols.insert(ck) {
                                            col_edges.push(ExternalColumnLineageEdge {
                                                source_db: sdb,
                                                source_schema: ssch,
                                                source_table: stbl,
                                                source_column: src_col.to_string(),
                                                target_db: tdb.clone(),
                                                target_schema: tsch.clone(),
                                                target_table: ttbl.clone(),
                                                target_column: tgt_col.clone(),
                                                transform: transform.clone(),
                                            });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    (nodes, edges, col_edges)
}

/// Universal Local Repo Folder Scanner: scans `.ipynb`, `.py`, `.sql` (dbt / PySpark / SQL scripts),
/// `pipeline-content.json`, compiled dbt `target/manifest.json`, and OpenLineage JSON events —
/// works with ALL 13 engines!
pub fn scan_local_repo_upstream(
    repo_root: &Path,
) -> Result<(Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>), String> {
    let (ns, es, _, _) = scan_local_repo_upstream_with_runtime(repo_root)?;
    Ok((ns, es))
}

pub fn scan_local_repo_upstream_with_runtime(
    repo_root: &Path,
) -> Result<(Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<ExternalColumnLineageEdge>, Vec<String>), String> {
    validate_repo_input_path(repo_root)?;
    if !repo_root.exists() {
        return Err(format!("Repository path '{}' does not exist.", repo_root.display()));
    }

    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs_visited = 0usize;
    let mut total_bytes = 0u64;

    if repo_root.is_file() {
        files.push(repo_root.to_path_buf());
    } else {
        collect_repo_files(repo_root, 0, &mut files, &mut dirs_visited, &mut total_bytes);
    }
    files.sort();

    let mut all_nodes: Vec<ExternalUpstreamNode> = Vec::new();
    let mut all_edges: Vec<ExternalUpstreamEdge> = Vec::new();
    let mut all_col_edges: Vec<ExternalColumnLineageEdge> = Vec::new();
    let mut runtime_sources: Vec<String> = Vec::new();

    for file in files {
        let Ok(raw) = read_repo_file_bounded(&file) else {
            continue;
        };
        let fname = file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("script")
            .to_string();
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&fname)
            .to_string();
        let ext = file
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let rel = file
            .strip_prefix(repo_root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");

        if fname.eq_ignore_ascii_case("manifest.json") {
            let (ns, es, cs) = parse_dbt_manifest_json(&raw);
            if !ns.is_empty() || !es.is_empty() {
                if !runtime_sources.iter().any(|s| s == "dbt manifest.json") {
                    runtime_sources.push("dbt manifest.json".to_string());
                }
                all_nodes.extend(ns);
                all_edges.extend(es);
                all_col_edges.extend(cs);
            }
            continue;
        }

        if fname.eq_ignore_ascii_case("pipeline-content.json") {
            let pname = file
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or(&stem)
                .trim_end_matches(".DataPipeline")
                .to_string();
            let (ns, es) = parse_fabric_pipeline_json(&pname, &raw);
            all_nodes.extend(ns);
            all_edges.extend(es);
            continue;
        }

        if ext == "json" || ext == "jsonl" || ext == "ndjson" {
            let (ns, es, cs) = parse_openlineage_events_json(&raw);
            if !ns.is_empty() || !es.is_empty() {
                if !runtime_sources.iter().any(|s| s == "OpenLineage") {
                    runtime_sources.push("OpenLineage".to_string());
                }
                all_nodes.extend(ns);
                all_edges.extend(es);
                all_col_edges.extend(cs);
            }
            continue;
        }

        if ext == "ipynb" {
            let (py_code, sql_cells) = extract_ipynb_source(&raw);
            let parsed = parse_python_or_notebook_code(&py_code, &sql_cells);
            if parsed.table_reads.is_empty()
                && parsed.table_writes.is_empty()
                && parsed.source_systems.is_empty()
                && parsed.config_entries.is_empty()
            {
                continue;
            }
            let preview = if !py_code.trim().is_empty() {
                py_code
            } else {
                sql_cells.join("\n-- cell --\n")
            };
            let (ns, es) = materialize_code_lineage(
                format!("code:repo_ipynb:{}", slug_id(&rel)),
                stem,
                format!("NOTEBOOK (.ipynb) · {}", rel),
                "pyspark".to_string(),
                preview,
                parsed,
                "",
            );
            all_nodes.extend(ns);
            all_edges.extend(es);
        } else if ext == "py" {
            let parsed = parse_python_or_notebook_code(&raw, &[]);
            if parsed.table_reads.is_empty()
                && parsed.table_writes.is_empty()
                && parsed.source_systems.is_empty()
                && parsed.config_entries.is_empty()
            {
                continue;
            }
            let (ns, es) = materialize_code_lineage(
                format!("code:repo_py:{}", slug_id(&rel)),
                stem,
                format!("PYTHON / PYSPARK · {}", rel),
                "pyspark".to_string(),
                raw,
                parsed,
                "",
            );
            all_nodes.extend(ns);
            all_edges.extend(es);
        } else if ext == "sql" {
            let mut parsed = parse_sql_script_lineage(&raw);
            let is_dbt = raw.contains("{{") && (raw.contains("ref(") || raw.contains("source("));
            // For dbt model files (`models/.../<model>.sql`), the file stem IS the output table/view!
            if is_dbt && parsed.table_writes.is_empty() && is_plausible_ident(&stem) {
                parsed.table_writes.push((String::new(), String::new(), stem.clone()));
            }
            if parsed.table_reads.is_empty()
                && parsed.table_writes.is_empty()
                && parsed.source_systems.is_empty()
                && parsed.config_entries.is_empty()
            {
                continue;
            }
            let eng = if is_dbt { "dbt" } else { "sql" };
            let badge = if is_dbt { "DBT MODEL" } else { "SQL SCRIPT" };
            let (ns, es) = materialize_code_lineage(
                format!("code:repo_sql:{}", slug_id(&rel)),
                stem,
                format!("{} · {}", badge, rel),
                eng.to_string(),
                raw,
                parsed,
                "",
            );
            all_nodes.extend(ns);
            all_edges.extend(es);
        }
    }

    Ok((all_nodes, all_edges, all_col_edges, runtime_sources))
}

fn collect_repo_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    dirs_visited: &mut usize,
    total_bytes: &mut u64,
) {
    if depth > 7 || *dirs_visited >= MAX_REPO_DIRS || out.len() >= MAX_REPO_FILES {
        return;
    }
    *dirs_visited += 1;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let in_openlineage_dir = dir
        .file_name()
        .and_then(|s| s.to_str())
        .map(|n| n.eq_ignore_ascii_case("openlineage"))
        .unwrap_or(false);
    for entry in entries.flatten() {
        if out.len() >= MAX_REPO_FILES || *total_bytes >= MAX_REPO_TOTAL_BYTES {
            break;
        }
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if meta.is_dir() {
            if name == "target" {
                // Allow compiled dbt `target/manifest.json` while skipping build artifacts!
                let manifest = p.join("manifest.json");
                if let Ok(mmeta) = std::fs::symlink_metadata(&manifest) {
                    if !mmeta.file_type().is_symlink()
                        && mmeta.is_file()
                        && mmeta.len() <= MAX_REPO_FILE_BYTES
                    {
                        *total_bytes = total_bytes.saturating_add(mmeta.len());
                        out.push(manifest);
                    }
                }
                continue;
            }
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "node_modules" | "venv" | "__pycache__" | "dist" | "build"
                )
            {
                continue;
            }
            collect_repo_files(&p, depth + 1, out, dirs_visited, total_bytes);
        } else if meta.is_file() {
            let low = name.to_ascii_lowercase();
            let interesting = low.ends_with(".ipynb")
                || low.ends_with(".py")
                || low.ends_with(".sql")
                || low == "pipeline-content.json"
                || low == "manifest.json"
                || low.contains("openlineage") && (low.ends_with(".json") || low.ends_with(".jsonl") || low.ends_with(".ndjson"))
                || (in_openlineage_dir && (low.ends_with(".json") || low.ends_with(".jsonl") || low.ends_with(".ndjson")));
            if interesting && meta.len() <= MAX_REPO_FILE_BYTES {
                *total_bytes = total_bytes.saturating_add(meta.len());
                out.push(p);
            }
        }
    }
}

fn read_repo_file_bounded(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_REPO_FILE_BYTES {
        return Err("Refused file".to_string());
    }
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_REPO_FILE_BYTES) as usize);
    f.take(MAX_REPO_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > MAX_REPO_FILE_BYTES {
        return Err("File too large".to_string());
    }
    String::from_utf8(buf).map_err(|e| e.to_string())
}

// ---------------- Lightweight Pure-Rust Token Helpers ----------------

fn slug_id(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    out.trim_matches('_').chars().take(64).collect()
}

fn is_plausible_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '$'))
        && !s.chars().all(|c| c.is_ascii_digit())
}

pub fn split_table_identifier(raw: &str) -> Option<(String, String, String)> {
    let cleaned = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '[' | ']' | ';' | ','));
    if cleaned.is_empty() || cleaned.contains("://") || cleaned.contains(' ') {
        return None;
    }
    let parts: Vec<String> = cleaned
        .split('.')
        .map(|p| p.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`' | '\'')).trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() || !parts.iter().all(|p| is_plausible_ident(p)) {
        return None;
    }
    let last = parts.last()?;
    if matches!(
        last.to_ascii_lowercase().as_str(),
        "select" | "from" | "where" | "as" | "set" | "values" | "true" | "false" | "null" | "none" | "table" | "view"
    ) {
        return None;
    }
    match parts.len() {
        1 => Some((String::new(), String::new(), parts[0].clone())),
        2 => Some((String::new(), parts[0].clone(), parts[1].clone())),
        n => Some((parts[n - 3].clone(), parts[n - 2].clone(), parts[n - 1].clone())),
    }
}

fn extract_call_string_args(src: &str, needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    let low_src = src.to_ascii_lowercase();
    let low_needle = needle.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = low_src[pos..].find(&low_needle) {
        let start = pos + rel + low_needle.len();
        pos = start;
        let rest = &src[start..];
        let trimmed = rest.trim_start();
        // Handle Python triple-quoted strings `"""..."""` or `'''...'''`
        if let Some(after) = trimmed.strip_prefix("\"\"\"").or_else(|| trimmed.strip_prefix("f\"\"\"")).or_else(|| trimmed.strip_prefix("r\"\"\"")) {
            if let Some(end) = after.find("\"\"\"") {
                out.push(after[..end].to_string());
                continue;
            }
        }
        if let Some(after) = trimmed.strip_prefix("'''").or_else(|| trimmed.strip_prefix("f'''")).or_else(|| trimmed.strip_prefix("r'''")) {
            if let Some(end) = after.find("'''") {
                out.push(after[..end].to_string());
                continue;
            }
        }
        // Extract up to first closing `)` and pull string literals inside (UTF-8 char-boundary safe!)
        let mut depth = 1i32;
        let mut slice_end = 0usize;
        for (idx, ch) in rest.char_indices().take(4096) {
            match ch {
                '(' => {
                    depth += 1;
                    slice_end = idx + ch.len_utf8();
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        slice_end = idx;
                        break;
                    }
                    slice_end = idx + ch.len_utf8();
                }
                _ => {
                    slice_end = idx + ch.len_utf8();
                }
            }
        }
        let arg_slice = &rest[..slice_end];
        for lit in extract_all_quoted_literals(arg_slice) {
            if !lit.trim().is_empty() {
                out.push(lit);
            }
        }
    }
    out
}

fn extract_dbt_source_calls(sql: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let low = sql.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = low[pos..].find("source(") {
        let start = pos + rel + 7;
        pos = start;
        let rest = &sql[start..];
        if let Some(close) = rest.find(')') {
            let lits = extract_all_quoted_literals(&rest[..close]);
            if lits.len() >= 2 && is_plausible_ident(&lits[0]) && is_plausible_ident(&lits[1]) {
                out.push((lits[0].clone(), lits[1].clone()));
            }
        }
    }
    out
}

fn extract_all_quoted_literals(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let q = bytes[i];
        if q == b'"' || q == b'\'' {
            let start = i + 1;
            i += 1;
            let mut buf = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let nxt = s[i + 1..].chars().next().unwrap_or(' ');
                    buf.push(nxt);
                    i += 1 + nxt.len_utf8();
                    continue;
                }
                if bytes[i] == q {
                    i += 1;
                    break;
                }
                if let Some(ch) = s[i..].chars().next() {
                    buf.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            let _ = start;
            if !buf.is_empty() && buf.len() <= 2048 {
                out.push(buf);
            }
            continue;
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn strip_sql_comments(sql: &str) -> String {
    let mut cleaned = String::with_capacity(sql.len());
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    let mut in_sq = false;
    while i < chars.len() {
        if !in_sq && i + 1 < chars.len() && chars[i] == '-' && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            cleaned.push(' ');
            continue;
        }
        if !in_sq && i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            cleaned.push(' ');
            continue;
        }
        if chars[i] == '\'' {
            in_sq = !in_sq;
        }
        cleaned.push(chars[i]);
        i += 1;
    }
    cleaned
}

fn extract_url_host(url: &str) -> String {
    let after = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host_port = after.split('/').next().unwrap_or("");
    let no_user = host_port.rsplit_once('@').map(|(_, h)| h).unwrap_or(host_port);
    no_user.split(':').next().unwrap_or("").trim().to_string()
}

fn short_uri_label(uri: &str, fallback: &str) -> String {
    let after = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    let parts: Vec<&str> = after.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[0], parts[parts.len() - 1])
    } else if let Some(first) = parts.first() {
        (*first).to_string()
    } else {
        fallback.to_string()
    }
}

fn jdbc_label(jdbc: &str) -> String {
    let rest = jdbc.strip_prefix("jdbc:").unwrap_or(jdbc);
    let kind = rest.split(':').next().unwrap_or("jdbc");
    let host = extract_url_host(rest);
    if host.is_empty() {
        format!("JDBC ({})", kind)
    } else {
        format!("{} · {}", kind.to_uppercase(), host)
    }
}

fn infer_saas_engine(host: &str) -> &'static str {
    let h = host.to_ascii_lowercase();
    if h.contains("salesforce.com") || h.contains("force.com") {
        "salesforce"
    } else if h.contains("dynamics.com") || h.contains("businesscentral") {
        "dynamics"
    } else if h.contains("xero.com") {
        "xero"
    } else if h.contains("stripe.com") {
        "stripe"
    } else if h.contains("hubspot.com") {
        "hubspot"
    } else if h.contains("sharepoint.com") || h.contains("graph.microsoft.com") {
        "sharepoint"
    } else if h.contains("amazonaws.com") {
        "s3"
    } else {
        "rest_api"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pyspark_notebook_fabric_pipeline_and_dbt_sql_with_secret_stripping() {
        let nb_json = serde_json::json!({
            "cells": [
                {
                    "cell_type": "code",
                    "source": [
                        "import requests\n",
                        "r = requests.get('https://api.stripe.com/v1/charges?api_key=sk_live_SECRET')\n",
                        "raw = spark.read.parquet('s3://contoso-landing/erp/orders.parquet')\n",
                        "dim = spark.table('bronze.dim_customer')\n",
                        "raw.write.mode('overwrite').saveAsTable('silver.fact_orders')\n"
                    ]
                },
                {
                    "cell_type": "code",
                    "source": [
                        "%%sql\n",
                        "CREATE OR REPLACE TABLE gold.fact_revenue AS SELECT * FROM silver.fact_orders JOIN bronze.dim_product ON 1=1\n"
                    ]
                }
            ]
        })
        .to_string();

        let (py, sqls) = extract_ipynb_source(&nb_json);
        let parsed = parse_python_or_notebook_code(&py, &sqls);
        assert!(parsed.source_systems.iter().any(|(e, l, d)| e == "stripe" && l == "api.stripe.com" && !d.contains("SECRET")));
        assert!(parsed.source_systems.iter().any(|(e, _, _)| e == "s3"));
        assert!(parsed.table_reads.iter().any(|(_, s, t)| s == "bronze" && t == "dim_customer"));
        assert!(parsed.table_reads.iter().any(|(_, s, t)| s == "bronze" && t == "dim_product"));
        assert!(parsed.table_writes.iter().any(|(_, s, t)| s == "silver" && t == "fact_orders"));
        assert!(parsed.table_writes.iter().any(|(_, s, t)| s == "gold" && t == "fact_revenue"));

        let dbt_sql = r#"
            SELECT o.*, c.region
            FROM {{ source('erp_raw', 'orders') }} o
            JOIN {{ ref('stg_customers') }} c ON o.cust_id = c.id
        "#;
        let dbt_parsed = parse_sql_script_lineage(dbt_sql);
        assert!(dbt_parsed.table_reads.iter().any(|(_, _, t)| t == "stg_customers"));
        assert!(dbt_parsed.source_systems.iter().any(|(e, l, _)| e == "dbt_source" && l == "erp_raw.orders"));

        let pipe_json = serde_json::json!({
            "properties": {
                "activities": [
                    {
                        "name": "CopyERP",
                        "type": "Copy",
                        "typeProperties": {
                            "source": { "type": "RestSource", "datasetSettings": { "typeProperties": { "table": "invoices" } } },
                            "sink": { "type": "LakehouseTableSink", "datasetSettings": { "typeProperties": { "schema": "dbo", "table": "brz_invoices" } } }
                        }
                    }
                ]
            }
        })
        .to_string();
        let (pnodes, pedges) = parse_fabric_pipeline_json("Ingest_ERP_Daily", &pipe_json);
        assert!(pnodes.iter().any(|n| n.stage == "source_system" && n.label.contains("invoices")));
        assert!(pnodes.iter().any(|n| n.stage == "upstream_code" && n.label == "Ingest_ERP_Daily"));
        assert!(pedges.iter().any(|e| e.edge_type == "code_writes_table" && e.target_table == "brz_invoices"));
    }

    #[test]
    fn parses_custom_sql_helpers_bronze_silver_constants_large_config_dicts_and_multi_ctes() {
        // 1. Silver notebook with BRONZE_TABLE read + SILVER_TABLE write via helper + multi-CTE SQL
        let silver_nb = r#"
"""Docstring with {braces} and quotes"""
BRONZE_TABLE = "Bronze.erp.raw_orders"
SILVER_TABLE = "silver.fact_orders"

def _sql_overwrite(df, table):
    spark.sql(f"INSERT OVERWRITE TABLE {table} SELECT * FROM _v")

df = spark.sql(f"""
WITH cte_parents AS (
    SELECT id, parent_id FROM {BRONZE_TABLE}
),
cte_children AS (
    SELECT id, parent_id FROM {BRONZE_TABLE}
)
SELECT p.id FROM cte_parents p INNER JOIN cte_children c ON p.id = c.parent_id
""")
_sql_overwrite(df, SILVER_TABLE)
"#;
        let parsed = parse_python_or_notebook_code(silver_nb, &[]);
        assert!(
            parsed.table_writes.iter().any(|(_, s, t)| s == "silver" && t == "fact_orders"),
            "Expected silver.fact_orders write, got {:?}",
            parsed.table_writes
        );
        assert!(
            !parsed.table_writes.iter().any(|(_, _, t)| t == "raw_orders"),
            "BRONZE_TABLE must NOT be treated as a write when SILVER_TABLE is present: {:?}",
            parsed.table_writes
        );
        assert!(
            parsed.table_reads.iter().any(|(d, s, t)| d == "Bronze" && s == "erp" && t == "raw_orders"),
            "Expected Bronze.erp.raw_orders read, got {:?}",
            parsed.table_reads
        );
        assert!(
            !parsed.table_reads.iter().any(|(_, _, t)| t == "cte_parents" || t == "cte_children"),
            "Comma-separated CTEs must NOT leak as tables: {:?}",
            parsed.table_reads
        );

        // 2. Large (>4KB) multi-entry TABLE_CONFIG with nested column_map
        let padding = (0..180)
            .map(|i| format!("        \"col_{i}\": \"target_col_{i}\",\n"))
            .collect::<String>();
        let cfg_nb = format!(
            r#"
"""Module doc with {{ignored_brace}}"""
TABLE_CONFIG = {{
    "dim_store": {{
        "bronze_table": "Bronze.crm.raw_store",
        "silver_table": "crm.dim_store",
        "column_map": {{
{padding}        }},
    }},
    "dim_product": {{
        "bronze_table": "Bronze.crm.raw_product",
        "silver_table": "crm.dim_product",
    }},
}}
"#
        );
        let cfg_parsed = parse_python_or_notebook_code(&cfg_nb, &[]);
        assert_eq!(cfg_parsed.config_entries.len(), 2);
        assert!(cfg_parsed.config_entries.iter().any(|e| {
            e.target_table.2 == "dim_store"
                && e.source_table.as_ref().map(|s| s.2.as_str()) == Some("raw_store")
        }));
        assert!(cfg_parsed.config_entries.iter().any(|e| {
            e.target_table.2 == "dim_product"
                && e.source_table.as_ref().map(|s| s.2.as_str()) == Some("raw_product")
        }));
    }

    #[test]
    fn parses_dbt_manifest_and_openlineage_column_lineage() {
        let manifest = r#"{
            "sources": {
                "source.contoso.erp.raw_orders": {
                    "database": "ContosoBronze",
                    "schema": "erp",
                    "name": "raw_orders",
                    "source_name": "erp"
                }
            },
            "nodes": {
                "model.contoso.stg_orders": {
                    "resource_type": "model",
                    "name": "stg_orders",
                    "database": "ContosoSilver",
                    "schema": "silver",
                    "alias": "fact_orders",
                    "description": "Cleaned orders model",
                    "compiled_code": "SELECT order_id, net_amount FROM ContosoBronze.erp.raw_orders",
                    "depends_on": {
                        "nodes": ["source.contoso.erp.raw_orders"]
                    }
                }
            }
        }"#;
        let (dn, de, _) = parse_dbt_manifest_json(manifest);
        assert!(dn.iter().any(|n| n.label == "stg_orders" && n.engine == "dbt"));
        assert!(de.iter().any(|e| e.edge_type == "code_reads_table" && e.target_table == "raw_orders"));
        assert!(de.iter().any(|e| e.edge_type == "code_writes_table" && e.target_table == "fact_orders"));

        let ol_event = r#"{
            "eventType": "COMPLETE",
            "job": { "namespace": "fabric", "name": "nb_silver_orders" },
            "inputs": [
                { "namespace": "onelake", "name": "ContosoBronze.Lakehouse/Tables/dbo/raw_orders" }
            ],
            "outputs": [
                {
                    "namespace": "onelake",
                    "name": "ContosoSilver.Lakehouse/Tables/dbo/fact_orders",
                    "facets": {
                        "columnLineage": {
                            "fields": {
                                "revenue_usd": {
                                    "inputFields": [
                                        {
                                            "namespace": "onelake",
                                            "name": "ContosoBronze.Lakehouse/Tables/dbo/raw_orders",
                                            "field": "gross_amount"
                                        }
                                    ],
                                    "transformationType": "TRANSFORM"
                                }
                            }
                        }
                    }
                }
            ]
        }"#;
        let (on, oe, oc) = parse_openlineage_events_json(ol_event);
        assert!(on.iter().any(|n| n.label == "nb_silver_orders"));
        assert!(oe.iter().any(|e| e.edge_type == "code_reads_table" && e.target_table == "raw_orders"));
        assert!(oe.iter().any(|e| e.edge_type == "code_writes_table" && e.target_table == "fact_orders"));
        assert!(
            oc.iter().any(|c| c.source_table == "raw_orders" && c.source_column == "gross_amount" && c.target_table == "fact_orders" && c.target_column == "revenue_usd"),
            "Expected OpenLineage column edge, got {:?}",
            oc
        );
    }

    #[test]
    fn parses_aws_glue_dynamic_frame_catalog_reads_and_writes() {
        let glue_py = r#"
import sys
from awsglue.context import GlueContext
src = glueContext.create_dynamic_frame.from_catalog(
    database="contoso_bronze", # source catalog db)
    table_name="raw_orders",
    transformation_ctx="src_ctx"
)
glueContext.write_dynamic_frame.from_catalog(
    frame=src,
    database="contoso_silver",
    table_name="fact_orders",
    transformation_ctx="dst_ctx"
)
sink = glueContext.getSink(path="s3://contoso-lakehouse/gold/", connection_type="s3")
sink.setCatalogInfo(catalogDatabase="contoso_gold", catalogTableName="sales_kpi")
"#;
        let parsed = parse_python_or_notebook_code(glue_py, &[]);
        assert!(
            parsed
                .table_reads
                .iter()
                .any(|(db, _, tbl)| db == "contoso_bronze" && tbl == "raw_orders"),
            "Expected Glue bronze read, got {:?}",
            parsed.table_reads
        );
        assert!(
            !parsed.table_reads.iter().any(|(_, _, tbl)| tbl == "contoso_bronze" || tbl == "src_ctx" || tbl == "fact_orders"),
            "Database names, transformation_ctx, or write targets must not leak into reads: {:?}",
            parsed.table_reads
        );
        assert!(
            parsed
                .table_writes
                .iter()
                .any(|(db, _, tbl)| db == "contoso_silver" && tbl == "fact_orders"),
            "Expected Glue silver write, got {:?}",
            parsed.table_writes
        );
        assert!(
            !parsed.table_writes.iter().any(|(_, _, tbl)| tbl == "contoso_silver" || tbl == "dst_ctx"),
            "Database names or transformation_ctx must not leak into writes: {:?}",
            parsed.table_writes
        );
        assert!(
            parsed
                .table_writes
                .iter()
                .any(|(db, _, tbl)| db == "contoso_gold" && tbl == "sales_kpi"),
            "Expected Glue setCatalogInfo gold write, got {:?}",
            parsed.table_writes
        );
    }
}
