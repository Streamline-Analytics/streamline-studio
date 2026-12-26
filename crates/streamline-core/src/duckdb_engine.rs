//! Embedded DuckDB + MotherDuck engine (`duckdb` crate with bundled `libduckdb`).
//! Supports local `.duckdb` / `.db` files, `:memory:` scratchpads, direct Parquet / CSV / JSON
//! file querying, MotherDuck (`md:`) cloud databases, Object Explorer, View/Table DDL,
//! and Estimated / Actual JSON Execution Plans.

use crate::models::{
    ActiveSessionItem, AuthMode, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem,
    PlanOperator, QueryMessage, QueryResultPayload, ResultSetGrid,
};
use crate::power_tools::ErCatalog;
use duckdb::{types::ValueRef, Connection};
use serde_json::Value;
use std::time::Instant;

fn escape_lit(s: &str) -> String {
    s.replace('\'', "''")
}

fn open_duckdb(profile: &ConnectionProfile) -> Result<Connection, String> {
    if profile.auth_mode == AuthMode::MotherDuck {
        let db = profile.database.trim();
        let token = profile.access_token.trim();
        let mut dsn = if db.is_empty() {
            "md:".to_string()
        } else if db.starts_with("md:") {
            db.to_string()
        } else {
            format!("md:{}", db)
        };
        if !token.is_empty() {
            let sep = if dsn.contains('?') { '&' } else { '?' };
            dsn.push_str(&format!("{}motherduck_token={}", sep, token));
        }
        return Connection::open(&dsn)
            .map_err(|e| format!("MotherDuck connection failed: {}", e));
    }

    let path = profile.file_path.trim();
    if path.is_empty() || path.eq_ignore_ascii_case(":memory:") {
        Connection::open_in_memory().map_err(|e| format!("DuckDB in-memory init failed: {}", e))
    } else {
        Connection::open(path).map_err(|e| format!("DuckDB open '{}' failed: {}", path, e))
    }
}

fn duck_val_to_string(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Boolean(b) => Some(b.to_string()),
        ValueRef::TinyInt(i) => Some(i.to_string()),
        ValueRef::SmallInt(i) => Some(i.to_string()),
        ValueRef::Int(i) => Some(i.to_string()),
        ValueRef::BigInt(i) => Some(i.to_string()),
        ValueRef::HugeInt(i) => Some(i.to_string()),
        ValueRef::UTinyInt(i) => Some(i.to_string()),
        ValueRef::USmallInt(i) => Some(i.to_string()),
        ValueRef::UInt(i) => Some(i.to_string()),
        ValueRef::UBigInt(i) => Some(i.to_string()),
        ValueRef::Float(f) => Some(f.to_string()),
        ValueRef::Double(f) => Some(f.to_string()),
        ValueRef::Decimal(d) => Some(d.to_string()),
        ValueRef::Text(bytes) => Some(String::from_utf8_lossy(bytes).to_string()),
        ValueRef::Blob(bytes) => Some(format!(
            "\\x{}",
            bytes.iter().map(|b| format!("{:02x}", b)).collect::<String>()
        )),
        ValueRef::Date32(days) => {
            let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)?;
            epoch
                .checked_add_signed(chrono::Duration::days(days as i64))
                .map(|d| d.to_string())
        }
        ValueRef::Timestamp(unit, val) => {
            let micros = match unit {
                duckdb::types::TimeUnit::Second => val.saturating_mul(1_000_000),
                duckdb::types::TimeUnit::Millisecond => val.saturating_mul(1_000),
                duckdb::types::TimeUnit::Microsecond => val,
                duckdb::types::TimeUnit::Nanosecond => val / 1_000,
            };
            chrono::DateTime::from_timestamp_micros(micros)
                .map(|dt| dt.format("%Y-%m-%d %H:%M:%S%.f").to_string())
                .or_else(|| Some(val.to_string()))
        }
        other => Some(format!("{:?}", other)),
    }
}

pub fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let conn = open_duckdb(profile)?;
    let ver: String = conn
        .query_row("SELECT version()", [], |r| r.get(0))
        .map_err(|e| format!("DuckDB version query failed: {}", e))?;
    Ok(format!("Connected: DuckDB {}", ver))
}

pub fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let conn = open_duckdb(profile)?;
    let mut stmt = conn
        .prepare("SELECT database_name FROM duckdb_databases() WHERE NOT internal ORDER BY database_name")
        .map_err(|e| format!("DuckDB list_databases failed: {}", e))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for r in rows.flatten() {
        out.push(r);
    }
    if out.is_empty() {
        out.push("memory".to_string());
    }
    Ok(out)
}

pub fn list_objects(profile: &ConnectionProfile, database: &str) -> Result<Vec<ObjectItem>, String> {
    let conn = open_duckdb(profile)?;
    Ok(read_objects(&conn, database, false)?.objects)
}

fn read_objects(
    conn: &Connection,
    database: &str,
    include_definitions: bool,
) -> Result<ErCatalog, String> {
    // Preserve the explorer's table-then-view ordering. Only request the SQL
    // text for lineage, where it replaces per-view calls to script_object.
    let definition = if include_definitions { "sql" } else { "NULL" };
    let query = format!(
        "SELECT schema_name, table_name, 'TABLE' AS kind, NULL::VARCHAR AS definition
         FROM duckdb_tables() WHERE NOT internal AND (?1 = '' OR database_name = ?1)
         UNION ALL
         SELECT schema_name, view_name, 'VIEW', {definition}
         FROM duckdb_views() WHERE NOT internal AND (?1 = '' OR database_name = ?1)
         ORDER BY kind, schema_name, table_name"
    );
    let mut stmt = conn
        .prepare(&query)
        .map_err(|e| format!("DuckDB catalog failed: {e}"))?;
    let rows = stmt
        .query_map([database.trim()], |row| {
            let item = ObjectItem {
                schema: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
            };
            Ok((item, row.get::<_, Option<String>>(3)?))
        })
        .map_err(|e| format!("DuckDB catalog failed: {e}"))?;
    let mut catalog = ErCatalog::default();
    for row in rows {
        let (item, ddl) = row.map_err(|e| format!("DuckDB catalog row failed: {e}"))?;
        if include_definitions {
            let id = format!("{}.{}", item.schema, item.name).to_ascii_lowercase();
            catalog.columns.entry(id.clone()).or_default();
            if item.kind == "VIEW" {
                catalog.views.insert(id, ddl.unwrap_or_default());
            }
        }
        catalog.objects.push(item);
    }
    Ok(catalog)
}

pub(crate) fn lineage_catalog(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<ErCatalog, String> {
    let mut conn = open_duckdb(profile)?;
    let tx = conn
        .transaction()
        .map_err(|e| format!("DuckDB catalog snapshot failed: {e}"))?;
    let mut catalog = read_objects(&tx, database, true)?;
    let mut stmt = tx
        .prepare(
            "SELECT schema_name, table_name, column_name, data_type, is_nullable
         FROM duckdb_columns() WHERE NOT internal AND (?1 = '' OR database_name = ?1)
         ORDER BY schema_name, table_name, column_index",
        )
        .map_err(|e| format!("DuckDB column catalog failed: {e}"))?;
    let rows = stmt
        .query_map([database.trim()], |row| {
            let schema: String = row.get(0)?;
            let name: String = row.get(1)?;
            let column = ColumnItem {
                name: row.get(2)?,
                data_type: row.get(3)?,
                nullable: row.get::<_, Option<bool>>(4)?.unwrap_or(true),
                is_primary_key: false,
            };
            Ok((format!("{schema}.{name}").to_ascii_lowercase(), column))
        })
        .map_err(|e| format!("DuckDB column catalog failed: {e}"))?;
    for row in rows {
        let (id, column) = row.map_err(|e| format!("DuckDB column metadata failed: {e}"))?;
        if let Some(columns) = catalog.columns.get_mut(&id) {
            columns.push(column);
        }
    }
    drop(stmt);
    tx.commit()
        .map_err(|e| format!("DuckDB catalog snapshot failed: {e}"))?;
    Ok(catalog)
}

pub fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let conn = open_duckdb(profile)?;
    let db_filter = if database.trim().is_empty() {
        String::new()
    } else {
        format!(" AND database_name = '{}'", escape_lit(database.trim()))
    };
    let q = format!(
        "SELECT column_name, data_type, is_nullable FROM duckdb_columns() \
         WHERE schema_name = '{}' AND table_name = '{}'{} ORDER BY column_index",
        escape_lit(schema),
        escape_lit(table),
        db_filter
    );
    let mut stmt = conn.prepare(&q).map_err(|e| format!("DuckDB list_columns failed: {}", e))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ColumnItem {
                name: r.get(0)?,
                data_type: r.get(1)?,
                nullable: r.get::<_, bool>(2).unwrap_or(true),
                is_primary_key: false,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

pub fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let conn = open_duckdb(profile)?;
    let db_filter = if database.trim().is_empty() {
        String::new()
    } else {
        format!(" AND database_name = '{}'", escape_lit(database.trim()))
    };
    let q = if kind.eq_ignore_ascii_case("VIEW") {
        format!(
            "SELECT sql FROM duckdb_views() WHERE schema_name = '{}' AND view_name = '{}'{} LIMIT 1",
            escape_lit(schema),
            escape_lit(name),
            db_filter
        )
    } else {
        format!(
            "SELECT sql FROM duckdb_tables() WHERE schema_name = '{}' AND table_name = '{}'{} LIMIT 1",
            escape_lit(schema),
            escape_lit(name),
            db_filter
        )
    };
    conn.query_row(&q, [], |r| r.get::<_, String>(0))
        .map_err(|e| format!("DuckDB script_object failed: {}", e))
}

pub fn parse_duckdb_plan_json(raw: &str) -> Option<PlanOperator> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let root = if let Some(arr) = parsed.as_array() {
        arr.first()?
    } else {
        &parsed
    };
    let total_time = root
        .get("timing")
        .or_else(|| root.get("operator_timing"))
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0)
        .max(0.0001);

    fn build(node: &Value, total_time: f64, seq: &mut usize) -> PlanOperator {
        *seq += 1;
        let op = node
            .get("name")
            .or_else(|| node.get("operator_name"))
            .or_else(|| node.get("operator_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("OPERATOR")
            .trim()
            .to_string();
        let extra = node
            .get("extra_info")
            .and_then(|v| {
                v.as_str()
                    .map(String::from)
                    .or_else(|| v.get("Table").and_then(|t| t.as_str()).map(String::from))
            })
            .filter(|s| !s.is_empty());
        let timing_s = node
            .get("timing")
            .or_else(|| node.get("operator_timing"))
            .and_then(|v| v.as_f64());
        let act_rows = node
            .get("cardinality")
            .or_else(|| node.get("operator_cardinality"))
            .and_then(|v| v.as_f64());
        let est_rows = node
            .pointer("/extra_info/Estimated Cardinality")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()))
            .or(act_rows)
            .unwrap_or(0.0);

        let pct = timing_s
            .map(|t| ((t / total_time) * 100.0).clamp(0.0, 100.0))
            .unwrap_or(0.0);

        let children = node
            .get("children")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().map(|c| build(c, total_time, seq)).collect())
            .unwrap_or_default();

        PlanOperator {
            id: format!("duck-{}", *seq),
            physical_op: op.clone(),
            logical_op: op,
            estimated_cost_pct: pct,
            subtree_cost: timing_s.unwrap_or(0.0),
            estimated_rows: est_rows,
            actual_rows: act_rows,
            actual_elapsed_ms: timing_s.map(|t| t * 1000.0),
            actual_cpu_ms: None,
            object_name: extra,
            children,
        }
    }

    let mut seq = 0;
    Some(build(root, total_time, &mut seq))
}

pub fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let start = Instant::now();
    let conn = open_duckdb(profile)?;

    if let Some(db) = database.map(str::trim).filter(|s| !s.is_empty()) {
        let _ = conn.execute(&format!("USE \"{}\"", db.replace('"', "\"\"")), []);
    }

    if estimated_plan || actual_plan {
        let trimmed = sql.trim().trim_end_matches(';');
        let explain_sql = if actual_plan {
            format!("EXPLAIN (ANALYZE, FORMAT JSON) {}", trimmed)
        } else {
            format!("EXPLAIN (FORMAT JSON) {}", trimmed)
        };
        let mut stmt = conn
            .prepare(&explain_sql)
            .map_err(|e| format!("DuckDB EXPLAIN failed: {}", e))?;
        let mut rows_iter = stmt.query([]).map_err(|e| e.to_string())?;
        let mut raw_plan = String::new();
        while let Some(row) = rows_iter.next().map_err(|e| e.to_string())? {
            if let Ok(val) = row.get::<_, String>(1) {
                raw_plan = val;
            } else if let Ok(val) = row.get::<_, String>(0) {
                raw_plan = val;
            }
        }
        let tree = parse_duckdb_plan_json(&raw_plan);
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "DuckDB {} execution plan generated in {} ms.",
                    if actual_plan { "actual" } else { "estimated" },
                    elapsed
                ),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: Some(raw_plan),
            plan_tree: tree,
            plan_mode: Some(if actual_plan { "actual" } else { "estimated" }.to_string()),
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let trimmed = sql.trim();
    let upper = crate::ai::strip_leading_sql_comments(trimmed).to_ascii_uppercase();
    let single_query = !crate::ai::has_multiple_sql_statements(trimmed);
    let returns_rows = upper.starts_with("SELECT")
        || upper.starts_with("WITH")
        || upper.starts_with("SHOW")
        || upper.starts_with("DESCRIBE")
        || upper.starts_with("DESC ")
        || upper.starts_with("SUMMARIZE")
        || upper.starts_with("PRAGMA")
        || upper.starts_with("FROM")
        || upper.starts_with("TABLE")
        || upper.starts_with("VALUES")
        || upper.starts_with("EXPLAIN");

    if !single_query || !returns_rows {
        conn.execute_batch(trimmed)
            .map_err(|e| format!("DuckDB execution failed: {}", e))?;
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!("DuckDB script completed in {} ms.", elapsed),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: None,
            plan_tree: None,
            plan_mode: None,
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let mut stmt = conn
        .prepare(trimmed)
        .map_err(|e| format!("DuckDB prepare failed: {}", e))?;

    let mut rows_iter = stmt
        .query([])
        .map_err(|e| format!("DuckDB query failed: {}", e))?;

    // Must fetch column metadata after stepping/executing in duckdb-rs
    let mut cols: Vec<ColumnDef> = Vec::new();
    let mut out_rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total: usize = 0;

    while let Some(row) = rows_iter.next().map_err(|e| format!("DuckDB row error: {}", e))? {
        if cols.is_empty() {
            let s = row.as_ref();
            for idx in 0..s.column_count() {
                let name = s
                    .column_name(idx)
                    .map(|c| c.to_string())
                    .unwrap_or_else(|_| format!("col_{}", idx));
                let dt = s.column_type(idx).to_string();
                cols.push(ColumnDef { name, data_type: dt });
            }
        }
        total += 1;
        if out_rows.len() < max_rows {
            let mut line = Vec::with_capacity(cols.len());
            for idx in 0..cols.len() {
                let val = row
                    .get_ref(idx)
                    .ok()
                    .and_then(duck_val_to_string);
                line.push(val);
            }
            out_rows.push(line);
        }
    }
    drop(rows_iter);
    // M24: Even when 0 rows were returned, extract column headers from the executed statement!
    if cols.is_empty() {
        let cnt = stmt.column_count();
        for idx in 0..cnt {
            let name = stmt
                .column_name(idx)
                .map(|c| c.to_string())
                .unwrap_or_else(|_| format!("col_{}", idx));
            let dt = stmt.column_type(idx).to_string();
            cols.push(ColumnDef { name, data_type: dt });
        }
    }

    let elapsed = start.elapsed().as_millis() as u64;
    let result_sets = if cols.is_empty() {
        vec![]
    } else {
        vec![ResultSetGrid {
            columns: cols,
            truncated: total > out_rows.len(),
            total_rows_read: total,
            rows: out_rows,
        }]
    };

    Ok(QueryResultPayload {
        result_sets,
        messages: vec![QueryMessage {
            level: "info".to_string(),
            text: format!("DuckDB query completed ({} rows) in {} ms.", total, elapsed),
            line: None,
        }],
        execution_ms: elapsed,
        engine_ms: Some(elapsed as i64),
        data_scanned_bytes: None,
        plan_xml: None,
        plan_tree: None,
        plan_mode: None,
        missing_indexes: vec![], server_timings: None, dax_plan: None,
    })
}

pub fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let conn = open_duckdb(profile)?;
    let mut stmt = conn
        .prepare("SELECT database_name, path, type FROM duckdb_databases() WHERE NOT internal")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ActiveSessionItem {
                session_id: r.get::<_, String>(0)?,
                status: "ATTACHED".to_string(),
                login_name: "local".to_string(),
                database_name: r.get::<_, String>(0)?,
                command: r.get::<_, String>(2).unwrap_or_else(|_| "duckdb".to_string()),
                wait_type: String::new(),
                blocking_session_id: String::new(),
                cpu_ms: 0,
                elapsed_ms: 0,
                sql_text: r.get::<_, Option<String>>(1)?.unwrap_or_else(|| ":memory:".to_string()),
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::EngineKind;

    #[test]
    fn duckdb_temp_file_end_to_end_ddl_query_and_plan() {
        let tmp = std::env::temp_dir().join(format!("streamline_duck_{}.duckdb", uuid::Uuid::new_v4()));
        let profile = ConnectionProfile {
            id: "duck-test".to_string(),
            name: "DuckDB Test".to_string(),
            group: String::new(),
            engine: EngineKind::Duckdb,
            auth_mode: AuthMode::LocalFile,
            host: String::new(),
            port: 0,
            database: String::new(),
            username: String::new(),
            password: String::new(),
            access_token: String::new(),
            trust_server_certificate: false,
            aws_profile: String::new(),
            aws_region: String::new(),
            catalog: String::new(),
            workgroup: String::new(),
            s3_output_location: String::new(),
            result_fetcher: String::new(),
            account: String::new(),
            warehouse: String::new(),
            role: String::new(),
            schema_name: String::new(),
            http_path: String::new(),
            tenant_id: String::new(),
            aws_sso_start_url: String::new(),
            aws_sso_region: String::new(),
            aws_sso_account_id: String::new(),
            aws_sso_role_name: String::new(),
            file_path: tmp.to_string_lossy().to_string(),
            project_id: String::new(),
            location: String::new(),
            service_account_json: String::new(),
            google_client_id: String::new(),
            google_client_secret: String::new(),
            ssl_mode: String::new(),
            ssh_enabled: false,
            ssh_host: String::new(),
            ssh_port: 22,
            ssh_user: String::new(),
            ssh_password: String::new(),
            ssh_key_path: String::new(),
            ssh_passphrase: String::new(),
        };

        assert!(test_connection(&profile).unwrap().contains("DuckDB"));
        execute_query(
            &profile,
            None,
            "CREATE TABLE items (id INTEGER, label VARCHAR); INSERT INTO items VALUES (1, 'alpha'), (2, 'beta'); CREATE VIEW vw_items AS SELECT id, upper(label) AS lbl FROM items;",
            100,
            false,
            false,
        )
        .unwrap();

        let objs = list_objects(&profile, "").unwrap();
        assert!(objs.iter().any(|o| o.name == "items" && o.kind == "TABLE"));
        assert!(objs.iter().any(|o| o.name == "vw_items" && o.kind == "VIEW"));

        let cols = list_columns(&profile, "", "main", "items").unwrap();
        assert_eq!(cols.len(), 2);

        let vddl = script_object(&profile, "", "main", "vw_items", "VIEW").unwrap();
        assert!(vddl.to_uppercase().contains("VIEW"));

        let res = execute_query(&profile, None, "SELECT id, lbl FROM vw_items ORDER BY id", 100, false, false).unwrap();
        assert_eq!(res.result_sets[0].rows.len(), 2);
        assert_eq!(res.result_sets[0].rows[0][1].as_deref(), Some("ALPHA"));

        // M23: Semicolon inside quoted literal must return a result grid (not run execute_batch)
        let semi = execute_query(&profile, None, "SELECT 'North;South' AS region;", 100, false, false).unwrap();
        assert_eq!(semi.result_sets.len(), 1);
        assert_eq!(semi.result_sets[0].rows[0][0].as_deref(), Some("North;South"));

        // M24: Zero-row SELECT must still return column headers
        let empty = execute_query(&profile, None, "SELECT id, label FROM items WHERE 1 = 0", 100, false, false).unwrap();
        assert_eq!(empty.result_sets.len(), 1);
        assert_eq!(empty.result_sets[0].columns.len(), 2);
        assert_eq!(empty.result_sets[0].columns[0].name, "id");
        assert_eq!(empty.result_sets[0].columns[1].name, "label");
        assert_eq!(empty.result_sets[0].rows.len(), 0);

        let plan = execute_query(&profile, None, "SELECT * FROM items WHERE id = 1", 100, true, false).unwrap();
        assert!(plan.plan_tree.is_some());

        let _ = std::fs::remove_file(&tmp);
    }
}
