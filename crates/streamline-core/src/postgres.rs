//! Pure-Rust PostgreSQL / Amazon Redshift / Supabase / Neon engine via `tokio-postgres`.
//! Supports TLS (`disable` / `prefer` / `require`), Object Explorer, View/Table DDL,
//! Estimated & Actual JSON Execution Plans (`EXPLAIN (FORMAT JSON)` / `EXPLAIN (ANALYZE, FORMAT JSON)`),
//! and Live Activity Monitor (`pg_stat_activity` + `pg_terminate_backend`).

use crate::models::{
    ActiveSessionItem, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem, PlanOperator,
    QueryMessage, QueryResultPayload, ResultSetGrid,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use futures_util::{pin_mut, StreamExt};
use native_tls::TlsConnector;
use postgres_native_tls::MakeTlsConnector;
use serde_json::Value;
use std::time::Instant;
use tokio_postgres::{
    types::{FromSql, Type},
    Client, Config, NoTls, Row,
};

fn escape_pg_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn escape_pg_lit(s: &str) -> String {
    s.replace('\'', "''")
}

async fn connect_pg(
    profile: &ConnectionProfile,
    database_override: Option<&str>,
) -> Result<Client, String> {
    let host = if profile.host.trim().is_empty() {
        "localhost"
    } else {
        profile.host.trim()
    };
    let port = if profile.port == 0 || profile.port == 1433 {
        5432
    } else {
        profile.port
    };
    let db = database_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = profile.database.trim();
            if d.is_empty() { None } else { Some(d) }
        })
        .unwrap_or("postgres");

    let mut cfg = Config::new();
    cfg.host(host);
    cfg.port(port);
    cfg.dbname(db);
    if !profile.username.trim().is_empty() {
        cfg.user(profile.username.trim());
    }
    if !profile.password.is_empty() {
        cfg.password(&profile.password);
    } else if !profile.access_token.is_empty() {
        cfg.password(&profile.access_token);
    }
    cfg.connect_timeout(std::time::Duration::from_secs(15));

    let ssl_mode = profile.ssl_mode.trim().to_ascii_lowercase();
    let is_local = matches!(host, "localhost" | "127.0.0.1" | "::1");
    let use_tls = match ssl_mode.as_str() {
        "disable" | "off" | "false" => false,
        "require" | "verify-ca" | "verify-full" => true,
        _ => !is_local,
    };

    if use_tls {
        let mut tls_builder = TlsConnector::builder();
        if profile.trust_server_certificate || ssl_mode != "verify-full" {
            tls_builder.danger_accept_invalid_certs(true);
            tls_builder.danger_accept_invalid_hostnames(true);
        }
        let connector = tls_builder
            .build()
            .map_err(|e| format!("PostgreSQL TLS init failed: {}", e))?;
        let tls = MakeTlsConnector::new(connector);
        match cfg.connect(tls).await {
            Ok((client, connection)) => {
                tokio::spawn(async move {
                    let _ = connection.await;
                });
                return Ok(client);
            }
            Err(e) if ssl_mode.is_empty() || ssl_mode == "prefer" => {
                // Fallback to plaintext if server doesn't support TLS in prefer mode
                let (client, connection) = cfg
                    .connect(NoTls)
                    .await
                    .map_err(|e2| format!("PostgreSQL connect failed (TLS: {}; plain: {})", e, e2))?;
                tokio::spawn(async move {
                    let _ = connection.await;
                });
                return Ok(client);
            }
            Err(e) => return Err(format!("PostgreSQL TLS connect failed: {}", e)),
        }
    }

    let (client, connection) = cfg
        .connect(NoTls)
        .await
        .map_err(|e| format!("PostgreSQL connect failed: {}", e))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(client)
}

/// Lossless pure-Rust PostgreSQL binary `NUMERIC` wire decoder (base-10000 digits, arbitrary precision — H14).
fn decode_pg_numeric_binary(raw: &[u8]) -> Result<String, String> {
    if raw.len() < 8 {
        return Err("truncated numeric header".to_string());
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]) as i32;
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let dscale = u16::from_be_bytes([raw[6], raw[7]]) as usize;

    match sign {
        0xC000 => return Ok("NaN".to_string()),
        0xD000 => return Ok("Infinity".to_string()),
        0xF000 => return Ok("-Infinity".to_string()),
        0x0000 | 0x4000 => {}
        _ => return Err(format!("unknown numeric sign 0x{:04x}", sign)),
    }
    if raw.len() < 8 + ndigits * 2 {
        return Err("truncated numeric digits".to_string());
    }
    let mut digits = Vec::with_capacity(ndigits);
    for i in 0..ndigits {
        let off = 8 + i * 2;
        digits.push(u16::from_be_bytes([raw[off], raw[off + 1]]));
    }

    let neg = sign == 0x4000;
    let mut out = String::new();
    if neg && (!digits.is_empty() || dscale > 0) {
        out.push('-');
    }

    // Integer part: groups from index 0..=weight
    if digits.is_empty() || weight < 0 {
        out.push('0');
    } else {
        for idx in 0..=(weight as usize) {
            let d = digits.get(idx).copied().unwrap_or(0);
            if idx == 0 {
                out.push_str(&d.to_string());
            } else {
                out.push_str(&format!("{:04}", d));
            }
        }
    }

    // Fractional part: `dscale` decimal digits after '.'
    if dscale > 0 {
        out.push('.');
        let mut frac = String::with_capacity(dscale + 4);
        let frac_groups = (dscale + 3) / 4;
        for g in 0..frac_groups {
            let group_pos: i32 = -(g as i32) - 1;
            let d = if group_pos <= weight {
                let idx = (weight - group_pos) as usize;
                digits.get(idx).copied().unwrap_or(0)
            } else {
                0
            };
            frac.push_str(&format!("{:04}", d));
        }
        out.push_str(&frac[..dscale]);
    }
    Ok(out)
}

/// Decode raw PostgreSQL cell bytes with explicit error propagation for malformed binary payloads (H14).
fn decode_pg_fallback_raw(col_name: &str, ty: &Type, raw: Option<&[u8]>) -> Result<Option<String>, String> {
    let Some(bytes) = raw else {
        return Ok(None);
    };
    if *ty == Type::NUMERIC {
        let s = decode_pg_numeric_binary(bytes).map_err(|e| {
            format!(
                "PostgreSQL NUMERIC decode error on column '{}' (type {}): {}",
                col_name,
                ty.name(),
                e
            )
        })?;
        return Ok(Some(s));
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.bytes().any(|b| b == 0) {
            return Ok(Some(s.to_string()));
        }
    }
    Ok(Some(format!("<{}>", ty.name())))
}

/// Fallback `FromSql` adapter that preserves SQL `NULL` (via `Option<PgFallbackText>`) while
/// decoding PostgreSQL `NUMERIC` losslessly and propagating malformed binary payloads as errors (H14).
struct PgFallbackText(String);

impl<'a> FromSql<'a> for PgFallbackText {
    fn from_sql(
        ty: &Type,
        raw: &'a [u8],
    ) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        match decode_pg_fallback_raw("", ty, Some(raw)) {
            Ok(Some(s)) => Ok(PgFallbackText(s)),
            Ok(None) => Ok(PgFallbackText(String::new())),
            Err(e) => Err(Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                e,
            ))),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

fn pg_cell_to_string(row: &Row, idx: usize, col_name: &str, ty: &Type) -> Result<Option<String>, String> {
    let map_err = |e: tokio_postgres::Error| {
        format!(
            "PostgreSQL decode error on column '{}' (type {}): {}",
            col_name,
            ty.name(),
            e
        )
    };
    match *ty {
        Type::BOOL => row.try_get::<_, Option<bool>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::INT2 => row.try_get::<_, Option<i16>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::INT4 => row.try_get::<_, Option<i32>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::INT8 => row.try_get::<_, Option<i64>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::OID => row.try_get::<_, Option<u32>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::FLOAT4 => row.try_get::<_, Option<f32>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::FLOAT8 => row.try_get::<_, Option<f64>>(idx).map_err(map_err).map(|o| o.map(|v| v.to_string())),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
            row.try_get::<_, Option<String>>(idx).map_err(map_err)
        }
        Type::UUID => row
            .try_get::<_, Option<uuid::Uuid>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|u| u.to_string())),
        Type::JSON | Type::JSONB => row
            .try_get::<_, Option<Value>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|v| v.to_string())),
        Type::DATE => row
            .try_get::<_, Option<NaiveDate>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|d| d.to_string())),
        Type::TIME => row
            .try_get::<_, Option<NaiveTime>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|t| t.to_string())),
        Type::TIMESTAMP => row
            .try_get::<_, Option<NaiveDateTime>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|dt| dt.format("%Y-%m-%d %H:%M:%S%.f").to_string())),
        Type::TIMESTAMPTZ => row
            .try_get::<_, Option<DateTime<Utc>>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|dt| dt.to_rfc3339())),
        Type::BYTEA => row
            .try_get::<_, Option<Vec<u8>>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|b| format!("\\x{}", b.iter().map(|x| format!("{:02x}", x)).collect::<String>()))),
        Type::TEXT_ARRAY | Type::VARCHAR_ARRAY => row
            .try_get::<_, Option<Vec<String>>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|v| serde_json::to_string(&v).unwrap_or_default())),
        Type::INT4_ARRAY => row
            .try_get::<_, Option<Vec<i32>>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|v| serde_json::to_string(&v).unwrap_or_default())),
        Type::INT8_ARRAY => row
            .try_get::<_, Option<Vec<i64>>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|v| serde_json::to_string(&v).unwrap_or_default())),
        Type::NUMERIC => row
            .try_get::<_, Option<PgFallbackText>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|v| v.0)),
        _ => row
            .try_get::<_, Option<PgFallbackText>>(idx)
            .map_err(map_err)
            .map(|o| o.map(|v| v.0)),
    }
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    let client = connect_pg(profile, None).await?;
    let row = client
        .query_one("SELECT version()", &[])
        .await
        .map_err(|e| format!("PostgreSQL version query failed: {}", e))?;
    let ver: String = row.get(0);
    let short = ver.split(',').next().unwrap_or(&ver).trim();
    Ok(format!("Connected: {}", short))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    let client = connect_pg(profile, None).await?;
    let rows = client
        .query(
            "SELECT datname FROM pg_database WHERE datistemplate = false ORDER BY datname",
            &[],
        )
        .await
        .map_err(|e| format!("PostgreSQL list_databases failed: {}", e))?;
    Ok(rows.into_iter().map(|r| r.get::<_, String>(0)).collect())
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<Vec<ObjectItem>, String> {
    let client = connect_pg(profile, Some(database)).await?;
    let mut out = Vec::new();

    let rows = client
        .query(
            "SELECT table_schema, table_name, table_type \
             FROM information_schema.tables \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema') \
             ORDER BY table_schema, table_name",
            &[],
        )
        .await
        .map_err(|e| format!("PostgreSQL list_objects failed: {}", e))?;
    for r in rows {
        let schema: String = r.get(0);
        let name: String = r.get(1);
        let ttype: String = r.get(2);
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

    // Materialized views (PostgreSQL-specific; ignored cleanly on Redshift if absent)
    if let Ok(mvs) = client
        .query(
            "SELECT schemaname, matviewname FROM pg_matviews ORDER BY schemaname, matviewname",
            &[],
        )
        .await
    {
        for r in mvs {
            out.push(ObjectItem {
                schema: r.get(0),
                name: r.get(1),
                kind: "VIEW".to_string(),
            });
        }
    }

    // Functions & procedures
    if let Ok(routines) = client
        .query(
            "SELECT routine_schema, routine_name, routine_type \
             FROM information_schema.routines \
             WHERE routine_schema NOT IN ('pg_catalog', 'information_schema') \
             ORDER BY routine_schema, routine_name \
             LIMIT 400",
            &[],
        )
        .await
    {
        for r in routines {
            let rtype: String = r.get(2);
            out.push(ObjectItem {
                schema: r.get(0),
                name: r.get(1),
                kind: if rtype.eq_ignore_ascii_case("PROCEDURE") {
                    "PROCEDURE".to_string()
                } else {
                    "FUNCTION".to_string()
                },
            });
        }
    }

    Ok(out)
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let client = connect_pg(profile, Some(database)).await?;
    let sql = format!(
        "SELECT c.column_name, c.data_type, (c.is_nullable = 'YES') AS nullable, \
         EXISTS ( \
           SELECT 1 FROM information_schema.table_constraints tc \
           JOIN information_schema.key_column_usage kcu \
             ON tc.constraint_name = kcu.constraint_name AND tc.table_schema = kcu.table_schema \
           WHERE tc.constraint_type = 'PRIMARY KEY' \
             AND tc.table_schema = c.table_schema \
             AND tc.table_name = c.table_name \
             AND kcu.column_name = c.column_name \
         ) AS is_pk \
         FROM information_schema.columns c \
         WHERE c.table_schema = '{}' AND c.table_name = '{}' \
         ORDER BY c.ordinal_position",
        escape_pg_lit(schema),
        escape_pg_lit(table)
    );
    let rows = client
        .query(&sql, &[])
        .await
        .map_err(|e| format!("PostgreSQL list_columns failed: {}", e))?;
    Ok(rows
        .into_iter()
        .map(|r| ColumnItem {
            name: r.get(0),
            data_type: r.get(1),
            nullable: r.get(2),
            is_primary_key: r.get(3),
        })
        .collect())
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let client = connect_pg(profile, Some(database)).await?;
    let fq = format!("{}.{}", escape_pg_ident(schema), escape_pg_ident(name));

    if kind.eq_ignore_ascii_case("VIEW") {
        let q = format!(
            "SELECT pg_get_viewdef('{}'::regclass, true)",
            escape_pg_lit(&fq)
        );
        if let Ok(row) = client.query_one(&q, &[]).await {
            let body: String = row.get(0);
            return Ok(format!("CREATE OR REPLACE VIEW {} AS\n{};", fq, body.trim_end_matches(';')));
        }
    } else if kind.eq_ignore_ascii_case("FUNCTION") || kind.eq_ignore_ascii_case("PROCEDURE") {
        let q = format!(
            "SELECT pg_get_functiondef(p.oid) FROM pg_proc p \
             JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = '{}' AND p.proname = '{}' LIMIT 1",
            escape_pg_lit(schema),
            escape_pg_lit(name)
        );
        if let Ok(row) = client.query_one(&q, &[]).await {
            let def: String = row.get(0);
            return Ok(def);
        }
    }

    let cols = list_columns(profile, database, schema, name).await?;
    if cols.is_empty() {
        return Err(format!("Could not retrieve DDL for {}", fq));
    }
    let col_lines: Vec<String> = cols
        .iter()
        .map(|c| {
            format!(
                "    {} {}{}{}",
                escape_pg_ident(&c.name),
                c.data_type,
                if c.nullable { "" } else { " NOT NULL" },
                if c.is_primary_key { " PRIMARY KEY" } else { "" }
            )
        })
        .collect();
    Ok(format!("CREATE TABLE {} (\n{}\n);", fq, col_lines.join(",\n")))
}

pub fn parse_pg_explain_json(raw: &str) -> Option<PlanOperator> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let root_plan = parsed.as_array()?.first()?.get("Plan")?;
    let total_cost = root_plan
        .get("Total Cost")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0)
        .max(0.0001);

    fn build(node: &Value, total_cost: f64, seq: &mut usize) -> PlanOperator {
        *seq += 1;
        let op = node
            .get("Node Type")
            .and_then(|v| v.as_str())
            .unwrap_or("Plan Node")
            .to_string();
        let join = node.get("Join Type").and_then(|v| v.as_str());
        let logical = if let Some(j) = join {
            format!("{} ({})", op, j)
        } else {
            op.clone()
        };
        let rel = node
            .get("Relation Name")
            .and_then(|v| v.as_str())
            .map(|r| {
                if let Some(s) = node.get("Schema").and_then(|v| v.as_str()) {
                    format!("{}.{}", s, r)
                } else {
                    r.to_string()
                }
            })
            .or_else(|| node.get("Index Name").and_then(|v| v.as_str()).map(String::from));

        let subtree_cost = node.get("Total Cost").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let child_values = node
            .get("Plans")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let child_cost_sum: f64 = child_values
            .iter()
            .map(|c| c.get("Total Cost").and_then(|v| v.as_f64()).unwrap_or(0.0))
            .sum();
        let own_cost = (subtree_cost - child_cost_sum).max(0.0);
        let pct = ((own_cost / total_cost) * 100.0).clamp(0.0, 100.0);

        let est_rows = node.get("Plan Rows").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let act_rows = node.get("Actual Rows").and_then(|v| v.as_f64());
        let act_ms = node.get("Actual Total Time").and_then(|v| v.as_f64());

        let children = child_values
            .iter()
            .map(|c| build(c, total_cost, seq))
            .collect();

        PlanOperator {
            id: format!("pg-{}", *seq),
            physical_op: op,
            logical_op: logical,
            estimated_cost_pct: pct,
            subtree_cost,
            estimated_rows: est_rows,
            actual_rows: act_rows,
            actual_elapsed_ms: act_ms,
            actual_cpu_ms: None,
            object_name: rel,
            children,
        }
    }

    let mut seq = 0;
    Some(build(root_plan, total_cost, &mut seq))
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
    let client = connect_pg(profile, database).await?;

    if estimated_plan || actual_plan {
        let trimmed = sql.trim().trim_end_matches(';');
        let explain_sql = if actual_plan {
            format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}", trimmed)
        } else {
            format!("EXPLAIN (FORMAT JSON) {}", trimmed)
        };
        let rows = client
            .query(&explain_sql, &[])
            .await
            .map_err(|e| format!("PostgreSQL EXPLAIN failed: {}", e))?;
        let raw_json = rows
            .first()
            .and_then(|r| {
                r.try_get::<_, Value>(0)
                    .ok()
                    .map(|v| serde_json::to_string_pretty(&v).unwrap_or_default())
                    .or_else(|| r.try_get::<_, String>(0).ok())
            })
            .unwrap_or_default();
        let tree = parse_pg_explain_json(&raw_json);
        let elapsed = start.elapsed().as_millis() as u64;
        return Ok(QueryResultPayload {
            result_sets: vec![],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "PostgreSQL {} execution plan generated in {} ms.",
                    if actual_plan { "actual" } else { "estimated" },
                    elapsed
                ),
                line: None,
            }],
            execution_ms: elapsed,
            engine_ms: Some(elapsed as i64),
            data_scanned_bytes: None,
            plan_xml: Some(raw_json),
            plan_tree: tree,
            plan_mode: Some(if actual_plan { "actual" } else { "estimated" }.to_string()),
            missing_indexes: vec![], server_timings: None, dax_plan: None,
        });
    }

    // Use simple_query first for multi-statement / DDL compatibility when non-SELECT,
    // or prepared query for rich typed columns on SELECT.
    let trimmed = sql.trim();
    let upper = crate::ai::strip_leading_sql_comments(trimmed).to_ascii_uppercase();
    let looks_like_select = upper.starts_with("SELECT")
        || upper.starts_with("WITH")
        || upper.starts_with("TABLE")
        || upper.starts_with("VALUES")
        || upper.starts_with("SHOW")
        || upper.starts_with("EXPLAIN");

    if looks_like_select && !crate::ai::has_multiple_sql_statements(trimmed) {
        // M24: Prepare first so column headers are always returned even for 0-row SELECT results!
        let stmt = client
            .prepare(trimmed)
            .await
            .map_err(|e| format!("PostgreSQL prepare failed: {}", e))?;
        let cols: Vec<ColumnDef> = stmt
            .columns()
            .iter()
            .map(|c| ColumnDef {
                name: c.name().to_string(),
                data_type: c.type_().name().to_string(),
            })
            .collect();

        // H16: Stream rows via `query_raw` stopping immediately after `max_rows` (+ 1 probe row) or 32 MB!
        const MAX_RESULT_BYTES: usize = 32 * 1024 * 1024;
        let row_stream = client
            .query_raw(&stmt, std::iter::empty::<&(dyn tokio_postgres::types::ToSql + Sync)>())
            .await
            .map_err(|e| format!("PostgreSQL query failed: {}", e))?;
        pin_mut!(row_stream);

        let mut out_rows = Vec::new();
        let mut total: usize = 0;
        let mut truncated = false;
        let mut buffered_bytes: usize = 0;

        while let Some(row_res) = row_stream.next().await {
            let row = row_res.map_err(|e| format!("PostgreSQL row stream failed: {}", e))?;
            total += 1;
            if out_rows.len() >= max_rows {
                truncated = true;
                break;
            }
            let mut line = Vec::with_capacity(row.columns().len());
            let mut row_bytes: usize = 0;
            for (i, c) in row.columns().iter().enumerate() {
                let cell = pg_cell_to_string(&row, i, c.name(), c.type_())?;
                if let Some(ref s) = cell {
                    row_bytes = row_bytes.saturating_add(s.len());
                }
                line.push(cell);
            }
            // H16: Enforce 32 MiB budget BEFORE retaining the proposed row
            if buffered_bytes.saturating_add(row_bytes) > MAX_RESULT_BYTES {
                truncated = true;
                break;
            }
            buffered_bytes = buffered_bytes.saturating_add(row_bytes);
            out_rows.push(line);
        }
        drop(row_stream);
        let elapsed = start.elapsed().as_millis() as u64;

        let grid = ResultSetGrid {
            columns: cols,
            rows: out_rows,
            truncated,
            total_rows_read: total,
        };
        return Ok(QueryResultPayload {
            result_sets: vec![grid],
            messages: vec![QueryMessage {
                level: "info".to_string(),
                text: format!(
                    "{} row(s) returned in {} ms{}.",
                    if truncated { max_rows.min(total) } else { total },
                    elapsed,
                    if truncated { " (truncated at row/memory cap)" } else { "" }
                ),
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

    // H16 & M24: Stream multi-statement / DDL / DML messages via `simple_query_raw` with a shared
    // 32 MiB byte budget AND handle `RowDescription` so empty SELECTs keep their column headers!
    const MAX_SIMPLE_BYTES: usize = 32 * 1024 * 1024;
    let simple_stream = client
        .simple_query_raw(trimmed)
        .await
        .map_err(|e| format!("PostgreSQL execution failed: {}", e))?;
    pin_mut!(simple_stream);

    let mut result_sets = Vec::new();
    let mut messages = Vec::new();
    let mut cur_cols: Vec<ColumnDef> = Vec::new();
    let mut cur_rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut cur_total: usize = 0;
    let mut cur_truncated = false;
    let mut shared_bytes: usize = 0;

    while let Some(msg_res) = simple_stream.next().await {
        let msg = msg_res.map_err(|e| format!("PostgreSQL batch stream failed: {}", e))?;
        match msg {
            tokio_postgres::SimpleQueryMessage::RowDescription(desc) => {
                if !cur_cols.is_empty() {
                    result_sets.push(ResultSetGrid {
                        columns: std::mem::take(&mut cur_cols),
                        rows: std::mem::take(&mut cur_rows),
                        truncated: cur_truncated || cur_total > max_rows,
                        total_rows_read: cur_total,
                    });
                    cur_total = 0;
                    cur_truncated = false;
                }
                for c in desc.iter() {
                    cur_cols.push(ColumnDef {
                        name: c.name().to_string(),
                        data_type: "text".to_string(),
                    });
                }
            }
            tokio_postgres::SimpleQueryMessage::Row(r) => {
                if cur_cols.is_empty() {
                    for c in r.columns() {
                        cur_cols.push(ColumnDef {
                            name: c.name().to_string(),
                            data_type: "text".to_string(),
                        });
                    }
                }
                cur_total += 1;
                if cur_rows.len() < max_rows && !cur_truncated {
                    let vals: Vec<Option<String>> = (0..r.columns().len())
                        .map(|i| r.get(i).map(String::from))
                        .collect();
                    let row_bytes: usize = vals.iter().map(|v| v.as_ref().map_or(0, |s| s.len())).sum();
                    if shared_bytes.saturating_add(row_bytes) > MAX_SIMPLE_BYTES {
                        cur_truncated = true;
                    } else {
                        shared_bytes = shared_bytes.saturating_add(row_bytes);
                        cur_rows.push(vals);
                    }
                } else {
                    cur_truncated = true;
                }
            }
            tokio_postgres::SimpleQueryMessage::CommandComplete(affected) => {
                if !cur_cols.is_empty() {
                    result_sets.push(ResultSetGrid {
                        columns: std::mem::take(&mut cur_cols),
                        rows: std::mem::take(&mut cur_rows),
                        truncated: cur_truncated || cur_total > max_rows,
                        total_rows_read: cur_total,
                    });
                    cur_total = 0;
                    cur_truncated = false;
                }
                messages.push(QueryMessage {
                    level: "info".to_string(),
                    text: format!("Command completed ({} rows affected).", affected),
                    line: None,
                });
            }
            _ => {}
        }
    }
    drop(simple_stream);
    let elapsed = start.elapsed().as_millis() as u64;
    if !cur_cols.is_empty() {
        result_sets.push(ResultSetGrid {
            columns: cur_cols,
            rows: cur_rows,
            truncated: cur_truncated || cur_total > max_rows,
            total_rows_read: cur_total,
        });
    }
    if messages.is_empty() {
        messages.push(QueryMessage {
            level: "info".to_string(),
            text: format!("Completed in {} ms.", elapsed),
            line: None,
        });
    }

    Ok(QueryResultPayload {
        result_sets,
        messages,
        execution_ms: elapsed,
        engine_ms: Some(elapsed as i64),
        data_scanned_bytes: None,
        plan_xml: None,
        plan_tree: None,
        plan_mode: None,
        missing_indexes: vec![], server_timings: None, dax_plan: None,
    })
}

pub async fn list_activity(
    profile: &ConnectionProfile,
    database: Option<&str>,
) -> Result<Vec<ActiveSessionItem>, String> {
    let client = connect_pg(profile, database).await?;
    let rows = client
        .query(
            "SELECT pid::text, COALESCE(state, ''), COALESCE(usename, ''), \
             COALESCE(datname, ''), COALESCE(wait_event_type, ''), \
             COALESCE(wait_event, ''), \
             COALESCE((EXTRACT(EPOCH FROM (now() - query_start)) * 1000)::bigint, 0), \
             COALESCE(query, '') \
             FROM pg_stat_activity \
             WHERE pid <> pg_backend_pid() \
             ORDER BY query_start DESC NULLS LAST LIMIT 100",
            &[],
        )
        .await
        .map_err(|e| format!("PostgreSQL list_activity failed: {}", e))?;

    Ok(rows
        .into_iter()
        .map(|r| ActiveSessionItem {
            session_id: r.get(0),
            status: r.get(1),
            login_name: r.get(2),
            database_name: r.get(3),
            command: r.get(4),
            wait_type: r.get(5),
            blocking_session_id: String::new(),
            cpu_ms: 0,
            elapsed_ms: r.get(6),
            sql_text: r.get(7),
        })
        .collect())
}

pub async fn kill_session(
    profile: &ConnectionProfile,
    database: Option<&str>,
    session_id: &str,
) -> Result<String, String> {
    let pid: i32 = session_id
        .trim()
        .parse()
        .map_err(|_| format!("Invalid PostgreSQL PID: {}", session_id))?;
    let client = connect_pg(profile, database).await?;
    let row = client
        .query_one("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .map_err(|e| format!("pg_terminate_backend failed: {}", e))?;
    let ok: bool = row.get(0);
    if ok {
        Ok(format!("Terminated PostgreSQL backend PID {}", pid))
    } else {
        Err(format!("PostgreSQL backend PID {} could not be terminated", pid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_postgres_explain_analyze_json() {
        let sample = r#"[
          {
            "Plan": {
              "Node Type": "Hash Join",
              "Join Type": "Inner",
              "Total Cost": 120.5,
              "Plan Rows": 500,
              "Actual Rows": 480,
              "Actual Total Time": 14.2,
              "Plans": [
                {
                  "Node Type": "Seq Scan",
                  "Schema": "public",
                  "Relation Name": "orders",
                  "Total Cost": 80.0,
                  "Plan Rows": 2000,
                  "Actual Rows": 1950,
                  "Actual Total Time": 6.1
                },
                {
                  "Node Type": "Index Scan",
                  "Schema": "public",
                  "Relation Name": "customers",
                  "Total Cost": 20.5,
                  "Plan Rows": 100,
                  "Actual Rows": 100,
                  "Actual Total Time": 1.8
                }
              ]
            }
          }
        ]"#;
        let tree = parse_pg_explain_json(sample).expect("should parse pg json plan");
        assert_eq!(tree.physical_op, "Hash Join");
        assert_eq!(tree.actual_rows, Some(480.0));
        assert_eq!(tree.children.len(), 2);
        assert_eq!(tree.children[0].object_name.as_deref(), Some("public.orders"));
        assert!(tree.children[0].estimated_cost_pct > 60.0);
    }

    #[test]
    fn decodes_pg_binary_numeric_losslessly() {
        // 12345.670 -> ndigits=3, weight=1, sign=0x0000, dscale=3, digits=[1, 2345, 6700]
        let mut buf = Vec::new();
        for w in [3u16, 1u16, 0x0000u16, 3u16, 1u16, 2345u16, 6700u16] {
            buf.extend_from_slice(&w.to_be_bytes());
        }
        assert_eq!(decode_pg_numeric_binary(&buf).unwrap(), "12345.670");

        // -0.0042 -> ndigits=1, weight=-1, sign=0x4000, dscale=4, digits=[42]
        let mut neg = Vec::new();
        for w in [1u16, (-1i16) as u16, 0x4000u16, 4u16, 42u16] {
            neg.extend_from_slice(&w.to_be_bytes());
        }
        assert_eq!(decode_pg_numeric_binary(&neg).unwrap(), "-0.0042");

        // NaN -> sign=0xC000
        let mut nan = Vec::new();
        for w in [0u16, 0u16, 0xC000u16, 0u16] {
            nan.extend_from_slice(&w.to_be_bytes());
        }
        assert_eq!(decode_pg_numeric_binary(&nan).unwrap(), "NaN");

        // H14: Boundary test — valid numeric, SQL NULL, malformed binary error, and unsupported binary type
        assert_eq!(decode_pg_fallback_raw("amount", &Type::NUMERIC, Some(&buf)).unwrap().as_deref(), Some("12345.670"));
        assert_eq!(decode_pg_fallback_raw("amount", &Type::NUMERIC, None).unwrap(), None);
        let err = decode_pg_fallback_raw("amount", &Type::NUMERIC, Some(&[0x00, 0x01, 0x00])).unwrap_err();
        assert!(err.contains("amount") && err.contains("numeric"), "Error must carry column & type context: {}", err);
        let unsupported = decode_pg_fallback_raw("geo", &Type::POINT, Some(&[0xff, 0x00, 0xfe])).unwrap();
        assert_eq!(unsupported.as_deref(), Some("<point>"));
    }
}
