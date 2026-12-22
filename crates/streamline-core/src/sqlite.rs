//! Embedded SQLite engine (`rusqlite` with bundled SQLite 3).
//! Supports local `.sqlite` / `.db` files and `:memory:`, full Object Explorer,
//! View/Table DDL (`sqlite_master`), and `EXPLAIN QUERY PLAN` visual trees.

use crate::models::{
    ActiveSessionItem, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem, PlanOperator,
    QueryMessage, QueryResultPayload, ResultSetGrid,
};
use rusqlite::{types::ValueRef, Connection};
use std::time::Instant;

fn open_sqlite(profile: &ConnectionProfile) -> Result<Connection, String> {
    let path = profile.file_path.trim();
    if path.is_empty() || path.eq_ignore_ascii_case(":memory:") {
        Connection::open_in_memory().map_err(|e| format!("SQLite in-memory failed: {}", e))
    } else {
        Connection::open(path).map_err(|e| format!("SQLite open '{}' failed: {}", path, e))
    }
}

fn sqlite_val_to_string(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(f.to_string()),
        ValueRef::Text(b) => Some(String::from_utf8_lossy(b).to_string()),
        ValueRef::Blob(b) => Some(format!(
            "\\x{}",
            b.iter().map(|x| format!("{:02x}", x)).collect::<String>()
        )),
    }
}

pub fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let conn = open_sqlite(profile)?;
    let ver: String = conn
        .query_row("SELECT sqlite_version()", [], |r| r.get(0))
        .map_err(|e| format!("SQLite version failed: {}", e))?;
    Ok(format!("Connected: SQLite {}", ver))
}

pub fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let conn = open_sqlite(profile)?;
    let mut stmt = conn
        .prepare("PRAGMA database_list")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| e.to_string())?;
    let mut out: Vec<String> = rows.flatten().collect();
    if out.is_empty() {
        out.push("main".to_string());
    }
    Ok(out)
}

pub fn list_objects(profile: &ConnectionProfile, _database: &str) -> Result<Vec<ObjectItem>, String> {
    let conn = open_sqlite(profile)?;
    let mut stmt = conn
        .prepare(
            "SELECT name, type FROM sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(0)?;
            let t: String = r.get(1)?;
            Ok(ObjectItem {
                schema: "main".to_string(),
                name,
                kind: if t.eq_ignore_ascii_case("view") {
                    "VIEW".to_string()
                } else {
                    "TABLE".to_string()
                },
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

pub fn list_columns(profile: &ConnectionProfile, table: &str) -> Result<Vec<ColumnItem>, String> {
    let conn = open_sqlite(profile)?;
    let q = format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\""));
    let mut stmt = conn.prepare(&q).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let name: String = r.get(1)?;
            let data_type: String = r.get(2)?;
            let notnull: i64 = r.get(3)?;
            let pk: i64 = r.get(5)?;
            Ok(ColumnItem {
                name,
                data_type: if data_type.is_empty() { "TEXT".to_string() } else { data_type },
                nullable: notnull == 0,
                is_primary_key: pk > 0,
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

pub fn script_object(profile: &ConnectionProfile, name: &str) -> Result<String, String> {
    let conn = open_sqlite(profile)?;
    conn.query_row(
        "SELECT sql FROM sqlite_master WHERE name = ?1 AND sql IS NOT NULL LIMIT 1",
        [name],
        |r| r.get::<_, String>(0),
    )
    .map_err(|e| format!("SQLite script_object failed: {}", e))
}

pub fn execute_query(
    profile: &ConnectionProfile,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let start = Instant::now();
    let conn = open_sqlite(profile)?;
    let trimmed = sql.trim();

    if estimated_plan || actual_plan {
        let q = format!("EXPLAIN QUERY PLAN {}", trimmed.trim_end_matches(';'));
        let mut stmt = conn
            .prepare(&q)
            .map_err(|e| format!("SQLite EXPLAIN failed: {}", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0).unwrap_or(0),
                    r.get::<_, i64>(1).unwrap_or(0),
                    r.get::<_, String>(3).unwrap_or_default(),
                ))
            })
            .map_err(|e| e.to_string())?;
        let mut lines = Vec::new();
        let mut children = Vec::new();
        for (id, parent, detail) in rows.flatten() {
            lines.push(format!("[{} -> {}] {}", id, parent, detail));
            children.push(PlanOperator {
                id: format!("sq-{}", id),
                physical_op: detail.clone(),
                logical_op: "SQLite Query Plan".to_string(),
                estimated_cost_pct: 0.0,
                subtree_cost: 0.0,
                estimated_rows: 0.0,
                actual_rows: None,
                actual_elapsed_ms: None,
                actual_cpu_ms: None,
                object_name: None,
                children: vec![],
            });
        }
        let elapsed = start.elapsed().as_millis() as u64;
        let tree = PlanOperator {
            id: "sq-root".to_string(),
            physical_op: "SQLite Query Plan".to_string(),
            logical_op: format!("{} step(s)", children.len()),
            estimated_cost_pct: 100.0,
            subtree_cost: 0.0,
            estimated_rows: 0.0,
            actual_rows: None,
            actual_elapsed_ms: None,
            actual_cpu_ms: None,
            object_name: None,
            children,
        };
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "SQLite EXPLAIN QUERY PLAN generated in {} ms{}.",
                    elapsed,
                    if actual_plan {
                        " (estimated plan only — SQLite does not support runtime EXPLAIN ANALYZE)"
                    } else {
                        ""
                    }
                ),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: Some(lines.join("\n")),
            plan_tree: Some(tree),
            plan_mode: Some("estimated".to_string()),
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    let upper = crate::ai::strip_leading_sql_comments(trimmed).to_ascii_uppercase();
    let single_query = !crate::ai::has_multiple_sql_statements(trimmed);
    let returns_rows = upper.starts_with("SELECT")
        || upper.starts_with("WITH")
        || upper.starts_with("PRAGMA")
        || upper.starts_with("VALUES")
        || upper.starts_with("EXPLAIN");

    if !single_query || !returns_rows {
        conn.execute_batch(trimmed)
            .map_err(|e| format!("SQLite execution failed: {}", e))?;
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!("SQLite script completed in {} ms.", elapsed),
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
        .map_err(|e| format!("SQLite prepare failed: {}", e))?;
    let cols: Vec<ColumnDef> = stmt
        .column_names()
        .into_iter()
        .map(|n| ColumnDef {
            name: n.to_string(),
            data_type: "ANY".to_string(),
        })
        .collect();
    let col_count = cols.len();
    let mut rows_iter = stmt.query([]).map_err(|e| format!("SQLite query failed: {}", e))?;
    let mut out_rows = Vec::new();
    let mut total: usize = 0;

    while let Some(row) = rows_iter.next().map_err(|e| e.to_string())? {
        total += 1;
        if out_rows.len() < max_rows {
            let mut line = Vec::with_capacity(col_count);
            for i in 0..col_count {
                line.push(row.get_ref(i).ok().and_then(sqlite_val_to_string));
            }
            out_rows.push(line);
        }
    }

    let elapsed = start.elapsed().as_millis() as u64;
    Ok(QueryResultPayload {
        result_sets: vec![ResultSetGrid {
            columns: cols,
            truncated: total > out_rows.len(),
            total_rows_read: total,
            rows: out_rows,
        }],
        messages: vec![QueryMessage {
            level: "info".to_string(),
            text: format!("SQLite returned {} row(s) in {} ms.", total, elapsed),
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
    let conn = open_sqlite(profile)?;
    let mut stmt = conn
        .prepare("PRAGMA database_list")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(ActiveSessionItem {
                session_id: r.get::<_, i64>(0)?.to_string(),
                status: "ATTACHED".to_string(),
                login_name: "local".to_string(),
                database_name: r.get::<_, String>(1)?,
                command: "sqlite".to_string(),
                wait_type: String::new(),
                blocking_session_id: String::new(),
                cpu_ms: 0,
                elapsed_ms: 0,
                sql_text: r.get::<_, String>(2).unwrap_or_else(|_| ":memory:".to_string()),
            })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AuthMode, EngineKind};

    #[test]
    fn sqlite_temp_file_end_to_end() {
        let tmp = std::env::temp_dir().join(format!("streamline_sq_{}.sqlite", uuid::Uuid::new_v4()));
        let profile = ConnectionProfile {
            id: "sq-test".to_string(),
            name: "SQLite Test".to_string(),
            group: String::new(),
            engine: EngineKind::Sqlite,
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

        assert!(test_connection(&profile).unwrap().contains("SQLite"));
        execute_query(
            &profile,
            "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT); INSERT INTO users VALUES (1, 'Luke'); CREATE VIEW vw_users AS SELECT * FROM users;",
            100,
            false,
            false,
        )
        .unwrap();

        let objs = list_objects(&profile, "main").unwrap();
        assert!(objs.iter().any(|o| o.name == "users" && o.kind == "TABLE"));
        assert!(objs.iter().any(|o| o.name == "vw_users" && o.kind == "VIEW"));

        let cols = list_columns(&profile, "users").unwrap();
        assert_eq!(cols.len(), 2);
        assert!(cols[0].is_primary_key);

        let ddl = script_object(&profile, "vw_users").unwrap();
        assert!(ddl.contains("CREATE VIEW"));

        let res = execute_query(&profile, "SELECT name FROM vw_users", 100, false, false).unwrap();
        assert_eq!(res.result_sets[0].rows[0][0].as_deref(), Some("Luke"));

        // M23: Semicolon inside quoted string must NOT misclassify SELECT as multi-statement batch
        let semi = execute_query(&profile, "SELECT 'North;South' AS region;", 100, false, false).unwrap();
        assert_eq!(semi.result_sets.len(), 1);
        assert_eq!(semi.result_sets[0].rows[0][0].as_deref(), Some("North;South"));

        // M24: Zero-row SELECT must still return column headers
        let empty = execute_query(&profile, "SELECT id, name FROM users WHERE 1 = 0", 100, false, false).unwrap();
        assert_eq!(empty.result_sets.len(), 1);
        assert_eq!(empty.result_sets[0].columns.len(), 2);
        assert_eq!(empty.result_sets[0].rows.len(), 0);

        let plan = execute_query(&profile, "SELECT * FROM users WHERE id = 1", 100, true, false).unwrap();
        assert!(plan.plan_tree.is_some());

        let _ = std::fs::remove_file(&tmp);
    }
}
