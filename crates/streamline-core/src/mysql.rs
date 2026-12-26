//! Pure-Rust MySQL / MariaDB / Aurora MySQL / TiDB engine via `mysql_async`.
//! Supports TLS, Object Explorer (databases, tables, views, procedures, functions, columns+PK),
//! View/Table DDL (`SHOW CREATE VIEW/TABLE`), Estimated & Actual Plans (`EXPLAIN FORMAT=JSON`
//! / `EXPLAIN ANALYZE`), and Live Activity Monitor (`SHOW FULL PROCESSLIST` + `KILL`).

use crate::models::{
    ActiveSessionItem, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem, PlanOperator,
    QueryMessage, QueryResultPayload, ResultSetGrid,
};
use futures_util::StreamExt;
use mysql_async::{prelude::*, OptsBuilder, Pool, Row, SslOpts, Value as MyVal};
use serde_json::Value;
use std::time::Instant;

fn escape_bt(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

fn escape_lit(s: &str) -> String {
    s.replace('\'', "''")
}

fn build_pool(profile: &ConnectionProfile, db_override: Option<&str>) -> Result<Pool, String> {
    let host = if profile.host.trim().is_empty() {
        "127.0.0.1"
    } else {
        profile.host.trim()
    };
    let port = if profile.port == 0 || profile.port == 1433 {
        3306
    } else {
        profile.port
    };
    let db = db_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = profile.database.trim();
            if d.is_empty() { None } else { Some(d) }
        });

    let mut opts = OptsBuilder::default()
        .ip_or_hostname(host)
        .tcp_port(port)
        .user(if profile.username.trim().is_empty() {
            Some("root".to_string())
        } else {
            Some(profile.username.trim().to_string())
        })
        .pass(if !profile.password.is_empty() {
            Some(profile.password.clone())
        } else if !profile.access_token.is_empty() {
            Some(profile.access_token.clone())
        } else {
            None
        });

    if let Some(d) = db {
        opts = opts.db_name(Some(d.to_string()));
    }

    let ssl_mode = profile.ssl_mode.trim().to_ascii_lowercase();
    let is_local = matches!(host, "localhost" | "127.0.0.1" | "::1");
    let use_tls = match ssl_mode.as_str() {
        "disable" | "off" | "false" => false,
        "require" | "verify-ca" | "verify-full" => true,
        _ => !is_local,
    };
    if use_tls {
        let mut ssl = SslOpts::default();
        if profile.trust_server_certificate || ssl_mode != "verify-full" {
            ssl = ssl
                .with_danger_accept_invalid_certs(true)
                .with_danger_skip_domain_validation(true);
        }
        opts = opts.ssl_opts(Some(ssl));
    }

    Ok(Pool::new(opts))
}

fn myval_to_string(v: MyVal) -> Option<String> {
    match v {
        MyVal::NULL => None,
        MyVal::Bytes(b) => Some(String::from_utf8_lossy(&b).to_string()),
        MyVal::Int(i) => Some(i.to_string()),
        MyVal::UInt(u) => Some(u.to_string()),
        MyVal::Float(f) => Some(f.to_string()),
        MyVal::Double(d) => Some(d.to_string()),
        MyVal::Date(y, m, d, h, min, s, us) => {
            if h == 0 && min == 0 && s == 0 && us == 0 {
                Some(format!("{:04}-{:02}-{:02}", y, m, d))
            } else if us == 0 {
                Some(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, m, d, h, min, s))
            } else {
                Some(format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
                    y, m, d, h, min, s, us
                ))
            }
        }
        MyVal::Time(neg, days, h, m, s, us) => {
            let sign = if neg { "-" } else { "" };
            let total_h = days * 24 + (h as u32);
            if us == 0 {
                Some(format!("{}{:02}:{:02}:{:02}", sign, total_h, m, s))
            } else {
                Some(format!("{}{:02}:{:02}:{:02}.{:06}", sign, total_h, m, s, us))
            }
        }
    }
}

/// Disconnects a temporary `mysql_async::Pool` after all checked-out connections have been dropped (N01).
/// `mysql_async::Pool::disconnect` waits indefinitely if any `Conn` is still alive, so callers MUST
/// drop `conn` first; we also bound shutdown with a 5s timeout as defense-in-depth.
async fn disconnect_pool_safely(pool: Pool) {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), pool.disconnect()).await;
}

fn exceeds_row_byte_budget(buffered_bytes: usize, row_bytes: usize, max_bytes: usize) -> bool {
    buffered_bytes.saturating_add(row_bytes) > max_bytes
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let pool = build_pool(profile, None)?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        let ver: Option<String> = conn
            .query_first("SELECT VERSION()")
            .await
            .map_err(|e| format!("MySQL version failed: {}", e))?;
        drop(conn);
        Ok::<String, String>(format!("Connected: MySQL {}", ver.unwrap_or_default()))
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let pool = build_pool(profile, None)?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        let dbs: Vec<String> = conn
            .query("SHOW DATABASES")
            .await
            .map_err(|e| format!("MySQL SHOW DATABASES failed: {}", e))?;
        drop(conn);
        Ok::<Vec<String>, String>(
            dbs.into_iter()
                .filter(|d| !matches!(d.as_str(), "information_schema" | "performance_schema" | "mysql" | "sys"))
                .collect(),
        )
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<Vec<ObjectItem>, String> {
    let pool = build_pool(profile, Some(database)).await_free_wrap(database, profile)?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        let mut out = Vec::new();
        let q = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE FROM information_schema.tables \
             WHERE TABLE_SCHEMA = '{}' ORDER BY TABLE_NAME",
            escape_lit(database)
        );
        let rows: Vec<(String, String, String)> = conn
            .query(q)
            .await
            .map_err(|e| format!("MySQL list_objects failed: {}", e))?;
        for (schema, name, ttype) in rows {
            let kind = if ttype.to_uppercase().contains("VIEW") {
                "VIEW"
            } else {
                "TABLE"
            };
            out.push(ObjectItem {
                schema,
                name,
                kind: kind.to_string(),
            });
        }

        let rq = format!(
            "SELECT ROUTINE_SCHEMA, ROUTINE_NAME, ROUTINE_TYPE FROM information_schema.routines \
             WHERE ROUTINE_SCHEMA = '{}' ORDER BY ROUTINE_NAME LIMIT 300",
            escape_lit(database)
        );
        if let Ok(routines) = conn.query::<(String, String, String), _>(rq).await {
            for (schema, name, rtype) in routines {
                out.push(ObjectItem {
                    schema,
                    name,
                    kind: if rtype.eq_ignore_ascii_case("PROCEDURE") {
                        "PROCEDURE".to_string()
                    } else {
                        "FUNCTION".to_string()
                    },
                });
            }
        }
        drop(conn);
        Ok::<Vec<ObjectItem>, String>(out)
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

trait PoolHelper {
    fn await_free_wrap(self, _db: &str, _p: &ConnectionProfile) -> Result<Pool, String>;
}
impl PoolHelper for Result<Pool, String> {
    fn await_free_wrap(self, _db: &str, _p: &ConnectionProfile) -> Result<Pool, String> {
        self
    }
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    _schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let pool = build_pool(profile, Some(database))?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        let q = format!(
            "SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY \
             FROM information_schema.columns \
             WHERE TABLE_SCHEMA = '{}' AND TABLE_NAME = '{}' \
             ORDER BY ORDINAL_POSITION",
            escape_lit(database),
            escape_lit(table)
        );
        let rows: Vec<(String, String, String, String)> = conn
            .query(q)
            .await
            .map_err(|e| format!("MySQL list_columns failed: {}", e))?;
        drop(conn);
        Ok::<Vec<ColumnItem>, String>(
            rows.into_iter()
                .map(|(name, data_type, nullable, key)| ColumnItem {
                    name,
                    data_type,
                    nullable: nullable.eq_ignore_ascii_case("YES"),
                    is_primary_key: key.eq_ignore_ascii_case("PRI"),
                })
                .collect(),
        )
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    _schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let pool = build_pool(profile, Some(database))?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        let fq = format!("{}.{}", escape_bt(database), escape_bt(name));
        let q = match kind.to_uppercase().as_str() {
            "VIEW" => format!("SHOW CREATE VIEW {}", fq),
            "PROCEDURE" => format!("SHOW CREATE PROCEDURE {}", fq),
            "FUNCTION" => format!("SHOW CREATE FUNCTION {}", fq),
            _ => format!("SHOW CREATE TABLE {}", fq),
        };
        let rows: Vec<Row> = conn
            .query(q)
            .await
            .map_err(|e| format!("MySQL SHOW CREATE failed: {}", e))?;
        drop(conn);
        if let Some(row) = rows.into_iter().next() {
            let vals = row.unwrap();
            let ddl_idx = if matches!(kind.to_uppercase().as_str(), "PROCEDURE" | "FUNCTION") {
                2
            } else {
                1
            };
            if let Some(v) = vals.into_iter().nth(ddl_idx).and_then(myval_to_string) {
                return Ok(v);
            }
        }
        Err(format!("No DDL returned for {}", fq))
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

pub fn parse_mysql_explain_json(raw: &str) -> Option<PlanOperator> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let qb = parsed.get("query_block")?;
    let total_cost = qb
        .pointer("/cost_info/query_cost")
        .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()))
        .unwrap_or(1.0)
        .max(0.0001);

    fn collect_tables(v: &Value, total_cost: f64, seq: &mut usize, out: &mut Vec<PlanOperator>) {
        if let Some(tbl) = v.get("table") {
            *seq += 1;
            let name = tbl
                .get("table_name")
                .and_then(|x| x.as_str())
                .unwrap_or("table")
                .to_string();
            let access = tbl
                .get("access_type")
                .and_then(|x| x.as_str())
                .unwrap_or("SCAN")
                .to_string();
            let key = tbl.get("key").and_then(|x| x.as_str());
            let cost = tbl
                .pointer("/cost_info/eval_cost")
                .or_else(|| tbl.pointer("/cost_info/read_cost"))
                .and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()))
                .unwrap_or(0.0);
            let rows = tbl
                .get("rows_examined_per_scan")
                .or_else(|| tbl.get("rows_produced_per_join"))
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            out.push(PlanOperator {
                id: format!("my-{}", *seq),
                physical_op: format!("Table {} ({})", access, key.unwrap_or("no index")),
                logical_op: access,
                estimated_cost_pct: ((cost / total_cost) * 100.0).clamp(0.0, 100.0),
                subtree_cost: cost,
                estimated_rows: rows,
                actual_rows: None,
                actual_elapsed_ms: None,
                actual_cpu_ms: None,
                object_name: Some(name),
                children: vec![],
            });
        }
        if let Some(nl) = v.get("nested_loop").and_then(|x| x.as_array()) {
            for item in nl {
                collect_tables(item, total_cost, seq, out);
            }
        }
        for k in ["ordering_operation", "grouping_operation", "duplicates_removal"] {
            if let Some(sub) = v.get(k) {
                collect_tables(sub, total_cost, seq, out);
            }
        }
    }

    let mut seq = 0;
    let mut children = Vec::new();
    collect_tables(qb, total_cost, &mut seq, &mut children);
    Some(PlanOperator {
        id: "my-root".to_string(),
        physical_op: "MySQL Query Block".to_string(),
        logical_op: format!("Total Cost: {:.2}", total_cost),
        estimated_cost_pct: 100.0,
        subtree_cost: total_cost,
        estimated_rows: children.first().map(|c| c.estimated_rows).unwrap_or(0.0),
        actual_rows: None,
        actual_elapsed_ms: None,
        actual_cpu_ms: None,
        object_name: None,
        children,
    })
}

pub async fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    sql: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let start = Instant::now();
    let pool = build_pool(profile, database)?;

    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;

        if estimated_plan || actual_plan {
            let trimmed = sql.trim().trim_end_matches(';');
            let explain_sql = if actual_plan {
                format!("EXPLAIN ANALYZE {}", trimmed)
            } else {
                format!("EXPLAIN FORMAT=JSON {}", trimmed)
            };
            let rows: Vec<Row> = conn
                .query(explain_sql)
                .await
                .map_err(|e| format!("MySQL EXPLAIN failed: {}", e))?;
            drop(conn);
            let raw = rows
                .into_iter()
                .filter_map(|r| r.unwrap().into_iter().next().and_then(myval_to_string))
                .collect::<Vec<_>>()
                .join("\n");
            let tree = if !actual_plan {
                parse_mysql_explain_json(&raw)
            } else {
                Some(PlanOperator {
                    id: "my-analyze".to_string(),
                    physical_op: "MySQL EXPLAIN ANALYZE".to_string(),
                    logical_op: "Actual Tree (see Raw Plan Text)".to_string(),
                    estimated_cost_pct: 100.0,
                    subtree_cost: 0.0,
                    estimated_rows: 0.0,
                    actual_rows: None,
                    actual_elapsed_ms: Some(start.elapsed().as_millis() as f64),
                    actual_cpu_ms: None,
                    object_name: None,
                    children: vec![],
                })
            };
            let elapsed = start.elapsed().as_millis() as u64;
            return Ok(QueryResultPayload {
                result_sets: vec![],
                messages: vec![QueryMessage {
                    level: "info".to_string(),
                    text: format!(
                        "MySQL {} execution plan generated in {} ms.",
                        if actual_plan { "actual" } else { "estimated" },
                        elapsed
                    ),
                    line: None,
                }],
                execution_ms: elapsed,
                engine_ms: Some(elapsed as i64),
                data_scanned_bytes: None,
                plan_xml: Some(raw),
                plan_tree: tree,
                plan_mode: Some(if actual_plan { "actual" } else { "estimated" }.to_string()),
                missing_indexes: vec![],
                server_timings: None,
                dax_plan: None,
            });
        }

        let mut result = conn
            .query_iter(sql.trim())
            .await
            .map_err(|e| format!("MySQL query failed: {}", e))?;

        let cols: Vec<ColumnDef> = result
            .columns()
            .map(|slice| {
                slice
                    .iter()
                    .map(|c| ColumnDef {
                        name: c.name_str().to_string(),
                        data_type: format!("{:?}", c.column_type()),
                    })
                    .collect()
            })
            .unwrap_or_default();

        // H16: Stream rows and check proposed row bytes BEFORE retaining so a single huge row cannot exceed 32 MiB
        const MAX_RESULT_BYTES: usize = 32 * 1024 * 1024;
        let mut out_rows = Vec::new();
        let mut total: usize = 0;
        let mut truncated = false;
        let mut buffered_bytes: usize = 0;
        if let Some(mut stream) = result
            .stream::<Row>()
            .await
            .map_err(|e| format!("MySQL row stream failed: {}", e))?
        {
            while let Some(row_res) = stream.next().await {
                let row = row_res.map_err(|e| format!("MySQL row fetch failed: {}", e))?;
                total += 1;
                if out_rows.len() >= max_rows {
                    truncated = true;
                    break;
                }
                let vals: Vec<Option<String>> = row.unwrap().into_iter().map(myval_to_string).collect();
                let row_bytes: usize = vals.iter().map(|v| v.as_ref().map_or(0, |s| s.len())).sum();
                if exceeds_row_byte_budget(buffered_bytes, row_bytes, MAX_RESULT_BYTES) {
                    truncated = true;
                    break;
                }
                buffered_bytes = buffered_bytes.saturating_add(row_bytes);
                out_rows.push(vals);
            }
        }
        drop(result);
        let affected = conn.affected_rows();
        drop(conn);
        let elapsed = start.elapsed().as_millis() as u64;

        let returned_rows = out_rows.len();
        let result_sets = if cols.is_empty() {
            vec![]
        } else {
            vec![ResultSetGrid {
                columns: cols,
                truncated: truncated || total > returned_rows,
                total_rows_read: total,
                rows: out_rows,
            }]
        };

        Ok(QueryResultPayload {
            result_sets,
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: if total > 0 {
                    format!(
                        "MySQL returned {} row(s) in {} ms{}.",
                        if truncated { returned_rows } else { total },
                        elapsed,
                        if truncated { " (truncated at row/memory cap)" } else { "" }
                    )
                } else {
                    format!("MySQL command completed ({} rows affected) in {} ms.", affected, elapsed)
                },
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: None,
            plan_tree: None,
            plan_mode: None,
            missing_indexes: vec![],
            server_timings: None,
            dax_plan: None,
        })
    }
    .await;

    // N01: Checked-out `conn` is ALWAYS dropped before `pool.disconnect()` on every branch
    disconnect_pool_safely(pool).await;
    res
}

pub async fn list_activity(profile: &ConnectionProfile) -> Result<Vec<ActiveSessionItem>, String> {
    let pool = build_pool(profile, None)?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        let rows: Vec<Row> = conn
            .query("SHOW FULL PROCESSLIST")
            .await
            .map_err(|e| format!("MySQL PROCESSLIST failed: {}", e))?;
        drop(conn);
        let mut out = Vec::new();
        for row in rows {
            let vals: Vec<Option<String>> = row.unwrap().into_iter().map(myval_to_string).collect();
            let get = |i: usize| vals.get(i).and_then(|x| x.clone()).unwrap_or_default();
            let secs: i64 = get(5).parse().unwrap_or(0);
            out.push(ActiveSessionItem {
                session_id: get(0),
                login_name: get(1),
                database_name: get(3),
                command: get(4),
                elapsed_ms: secs * 1000,
                status: get(6),
                sql_text: get(7),
                wait_type: String::new(),
                blocking_session_id: String::new(),
                cpu_ms: 0,
            });
        }
        Ok::<Vec<ActiveSessionItem>, String>(out)
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

pub async fn kill_session(profile: &ConnectionProfile, session_id: &str) -> Result<String, String> {
    let id: u64 = session_id
        .trim()
        .parse()
        .map_err(|_| format!("Invalid MySQL process ID: {}", session_id))?;
    let pool = build_pool(profile, None)?;
    let res = async {
        let mut conn = pool
            .get_conn()
            .await
            .map_err(|e| format!("MySQL connect failed: {}", e))?;
        conn.query_drop(format!("KILL {}", id))
            .await
            .map_err(|e| format!("MySQL KILL failed: {}", e))?;
        drop(conn);
        Ok::<String, String>(format!("Terminated MySQL process {}", id))
    }
    .await;
    disconnect_pool_safely(pool).await;
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mysql_explain_json() {
        let sample = r#"{
          "query_block": {
            "select_id": 1,
            "cost_info": { "query_cost": "12.50" },
            "nested_loop": [
              {
                "table": {
                  "table_name": "orders",
                  "access_type": "ref",
                  "key": "idx_customer",
                  "rows_examined_per_scan": 120,
                  "cost_info": { "eval_cost": "8.00" }
                }
              }
            ]
          }
        }"#;
        let tree = parse_mysql_explain_json(sample).expect("should parse mysql explain json");
        assert_eq!(tree.children.len(), 1);
        assert_eq!(tree.children[0].object_name.as_deref(), Some("orders"));
        assert!(tree.children[0].estimated_cost_pct > 50.0);
    }

    #[test]
    fn h16_row_byte_budget_rejects_oversized_single_row() {
        assert!(!exceeds_row_byte_budget(0, 1024, 32 * 1024 * 1024));
        assert!(exceeds_row_byte_budget(0, 33 * 1024 * 1024, 32 * 1024 * 1024));
        assert!(exceeds_row_byte_budget(31 * 1024 * 1024, 2 * 1024 * 1024, 32 * 1024 * 1024));
    }
}
