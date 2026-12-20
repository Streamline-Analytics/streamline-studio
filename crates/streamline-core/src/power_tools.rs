//! Power-User Tools shared across all 12 SQL engines:
//! 1. Instant Column Data Profiler (null %, distincts, min/max/avg, top-5 value distributions)
//! 2. Cross-Engine Schema & Data Diff (column diff + ALTER TABLE SQL + key-based row/cell diff)
//! 3. Interactive ER Diagram & View Lineage (PK/FK inference + View DDL FROM/JOIN parser + Mermaid)
//! 4. Cross-Engine Federation via Embedded DuckDB (pull from any of the 12 engines → JOIN in DuckDB)

use crate::dispatcher;
use crate::models::{
    ColumnDef, ColumnItem, ColumnProfileStats, ConnectionProfile, DataDiffCell, DiffRequest,
    DiffReport, EngineKind, ErEdge, ErGraph, ErNode, FederationRequest, QueryMessage,
    QueryResultPayload, ResultSetGrid, SchemaDiffCol, TableProfileReport, TopValueItem,
};
use duckdb::Connection as DuckConn;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Quote a schema/table pair appropriately for any of the 12 supported engines.
pub fn quote_table_for_engine(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
) -> String {
    match profile.engine {
        EngineKind::Fabric | EngineKind::SqlServer => {
            format!("[{}].[{}]", schema.replace(']', "]]"), table.replace(']', "]]"))
        }
        EngineKind::Athena => {
            let db = if database.is_empty() { schema } else { database };
            format!("\"{}\".\"{}\"", db.replace('"', "\"\""), table.replace('"', "\"\""))
        }
        EngineKind::Snowflake => format!(
            "\"{}\".\"{}\".\"{}\"",
            database.replace('"', "\"\""),
            schema.replace('"', "\"\""),
            table.replace('"', "\"\"")
        ),
        EngineKind::Databricks => {
            let esc = |s: &str| s.replace('`', "``");
            if !profile.catalog.trim().is_empty() {
                format!(
                    "`{}`.`{}`.`{}`",
                    esc(profile.catalog.trim()),
                    esc(database),
                    esc(table)
                )
            } else {
                format!("`{}`.`{}`", esc(database), esc(table))
            }
        }
        EngineKind::Bigquery => {
            let esc = |s: &str| s.replace('`', "");
            if !profile.project_id.trim().is_empty() {
                format!(
                    "`{}.{}.{}`",
                    esc(profile.project_id.trim()),
                    esc(database),
                    esc(table)
                )
            } else {
                format!("`{}.{}`", esc(database), esc(table))
            }
        }
        EngineKind::Postgres | EngineKind::Duckdb | EngineKind::Trino => {
            if schema.is_empty() {
                format!("\"{}\"", table.replace('"', "\"\""))
            } else {
                format!("\"{}\".\"{}\"", schema.replace('"', "\"\""), table.replace('"', "\"\""))
            }
        }
        EngineKind::Mysql | EngineKind::Clickhouse => {
            let db = if database.is_empty() { schema } else { database };
            if db.is_empty() {
                format!("`{}`", table.replace('`', "``"))
            } else {
                format!("`{}`.`{}`", db.replace('`', "``"), table.replace('`', "``"))
            }
        }
        EngineKind::Sqlite => format!("\"{}\"", table.replace('"', "\"\"")),
        EngineKind::PowerBi => format!("'{}'", table.replace('\'', "''")),
    }
}

fn select_sample_sql(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
    limit: usize,
) -> String {
    let target = quote_table_for_engine(profile, database, schema, table);
    if profile.engine == EngineKind::PowerBi {
        format!("EVALUATE TOPN({}, {})", limit, target)
    } else if matches!(profile.engine, EngineKind::Fabric | EngineKind::SqlServer) {
        format!("SELECT TOP {} * FROM {}", limit, target)
    } else {
        format!("SELECT * FROM {} LIMIT {}", target, limit)
    }
}

// ============================================================================
// 1. Instant Column Data Profiler
// ============================================================================

pub fn profile_result_grid(title: &str, grid: &ResultSetGrid) -> TableProfileReport {
    let row_count = grid.rows.len();
    let mut columns = Vec::with_capacity(grid.columns.len());

    for (col_idx, col) in grid.columns.iter().enumerate() {
        let mut null_count: usize = 0;
        let mut freq: HashMap<&str, usize> = HashMap::new();
        let mut num_sum: f64 = 0.0;
        let mut num_count: usize = 0;
        let mut num_min: Option<f64> = None;
        let mut num_max: Option<f64> = None;
        let mut str_min: Option<&str> = None;
        let mut str_max: Option<&str> = None;
        let mut min_len: usize = usize::MAX;
        let mut max_len: usize = 0;

        for row in &grid.rows {
            match row.get(col_idx).and_then(|c| c.as_deref()) {
                None => null_count += 1,
                Some(v) => {
                    *freq.entry(v).or_insert(0) += 1;
                    let len = v.chars().count();
                    if len < min_len {
                        min_len = len;
                    }
                    if len > max_len {
                        max_len = len;
                    }
                    if let Ok(n) = v.trim().parse::<f64>() {
                        if n.is_finite() {
                            num_sum += n;
                            num_count += 1;
                            num_min = Some(num_min.map_or(n, |cur| cur.min(n)));
                            num_max = Some(num_max.map_or(n, |cur| cur.max(n)));
                        }
                    }
                    str_min = Some(str_min.map_or(v, |cur| if v < cur { v } else { cur }));
                    str_max = Some(str_max.map_or(v, |cur| if v > cur { v } else { cur }));
                }
            }
        }

        let non_null = row_count.saturating_sub(null_count);
        let all_numeric = non_null > 0 && num_count == non_null;
        let distinct_count = freq.len();

        let mut top: Vec<(&str, usize)> = freq.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let top_values: Vec<TopValueItem> = top
            .into_iter()
            .take(5)
            .map(|(val, cnt)| TopValueItem {
                value: if val.chars().count() > 80 {
                    format!("{}…", val.chars().take(79).collect::<String>())
                } else {
                    val.to_string()
                },
                count: cnt,
                pct: if row_count > 0 {
                    (cnt as f64 / row_count as f64) * 100.0
                } else {
                    0.0
                },
            })
            .collect();

        let (min_val, max_val, avg_val) = if all_numeric {
            (
                num_min.map(|n| format_clean_float(n)),
                num_max.map(|n| format_clean_float(n)),
                Some(num_sum / num_count as f64),
            )
        } else {
            (
                str_min.map(|s| s.chars().take(60).collect()),
                str_max.map(|s| s.chars().take(60).collect()),
                None,
            )
        };

        columns.push(ColumnProfileStats {
            name: col.name.clone(),
            data_type: col.data_type.clone(),
            total_rows: row_count,
            null_count,
            null_pct: if row_count > 0 {
                (null_count as f64 / row_count as f64) * 100.0
            } else {
                0.0
            },
            distinct_count,
            min_val,
            max_val,
            avg_val,
            min_len: if min_len == usize::MAX { 0 } else { min_len },
            max_len,
            top_values,
        });
    }

    TableProfileReport {
        title: title.to_string(),
        row_count,
        column_count: columns.len(),
        truncated: grid.truncated,
        columns,
    }
}

fn format_clean_float(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else {
        format!("{:.4}", v)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub async fn profile_table(
    profile: &ConnectionProfile,
    database: &str,
    schema: &str,
    table: &str,
    sample_limit: usize,
) -> Result<TableProfileReport, String> {
    let lim = sample_limit.clamp(100, 25_000);
    let sql = select_sample_sql(profile, database, schema, table, lim);
    let payload = dispatcher::execute_query(profile, Some(database), &sql, lim, false, false).await?;
    let grid = payload
        .result_sets
        .first()
        .ok_or_else(|| "Table returned no columns to profile.".to_string())?;
    Ok(profile_result_grid(&format!("{}.{}", schema, table), grid))
}

// ============================================================================
// 2. Cross-Engine Schema & Data Diff
// ============================================================================

pub async fn compare_tables(req: &DiffRequest) -> Result<DiffReport, String> {
    let (src_cols, tgt_cols) = tokio::try_join!(
        dispatcher::list_columns(
            &req.source.profile,
            &req.source.database,
            &req.source.schema,
            &req.source.table
        ),
        dispatcher::list_columns(
            &req.target.profile,
            &req.target.database,
            &req.target.schema,
            &req.target.table
        ),
    )?;

    let _src_map: HashMap<String, &ColumnItem> = src_cols
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();
    let tgt_map: HashMap<String, &ColumnItem> = tgt_cols
        .iter()
        .map(|c| (c.name.to_ascii_lowercase(), c))
        .collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut schema_diffs: Vec<SchemaDiffCol> = Vec::new();
    let mut migration_lines: Vec<String> = Vec::new();
    let tgt_fq = quote_table_for_engine(
        &req.target.profile,
        &req.target.database,
        &req.target.schema,
        &req.target.table,
    );

    for sc in &src_cols {
        let key = sc.name.to_ascii_lowercase();
        seen.insert(key.clone());
        match tgt_map.get(&key) {
            None => {
                schema_diffs.push(SchemaDiffCol {
                    column: sc.name.clone(),
                    status: "added".to_string(),
                    source_type: Some(sc.data_type.clone()),
                    target_type: None,
                    source_nullable: Some(sc.nullable),
                    target_nullable: None,
                });
                let safe_col = format!("\"{}\"", sc.name.replace('"', "\"\""));
                let safe_type: String = sc
                    .data_type
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '(' | ')' | ',' | ' '))
                    .collect();
                let safe_type = if safe_type.trim().is_empty() {
                    "VARCHAR(255)".to_string()
                } else {
                    safe_type
                };
                migration_lines.push(format!(
                    "ALTER TABLE {} ADD {} {};",
                    tgt_fq, safe_col, safe_type
                ));
            }
            Some(tc) => {
                let same_type = sc.data_type.eq_ignore_ascii_case(&tc.data_type);
                let same_null = sc.nullable == tc.nullable;
                let status = if same_type && same_null {
                    "same"
                } else {
                    "modified"
                };
                if status == "modified" {
                    migration_lines.push(format!(
                        "-- Column {} differs: source={} (null={}) vs target={} (null={})",
                        sc.name, sc.data_type, sc.nullable, tc.data_type, tc.nullable
                    ));
                }
                schema_diffs.push(SchemaDiffCol {
                    column: sc.name.clone(),
                    status: status.to_string(),
                    source_type: Some(sc.data_type.clone()),
                    target_type: Some(tc.data_type.clone()),
                    source_nullable: Some(sc.nullable),
                    target_nullable: Some(tc.nullable),
                });
            }
        }
    }

    for tc in &tgt_cols {
        let key = tc.name.to_ascii_lowercase();
        if !seen.contains(&key) {
            schema_diffs.push(SchemaDiffCol {
                column: tc.name.clone(),
                status: "removed".to_string(),
                source_type: None,
                target_type: Some(tc.data_type.clone()),
                source_nullable: None,
                target_nullable: Some(tc.nullable),
            });
            let safe_col = format!("\"{}\"", tc.name.replace('"', "\"\""));
            migration_lines.push(format!(
                "-- Target-only column (review before dropping):\n-- ALTER TABLE {} DROP COLUMN {};",
                tgt_fq, safe_col
            ));
        }
    }

    // Fetch sample rows from both tables concurrently
    let lim = req.sample_limit.clamp(50, 10_000);
    let src_sql = select_sample_sql(
        &req.source.profile,
        &req.source.database,
        &req.source.schema,
        &req.source.table,
        lim,
    );
    let tgt_sql = select_sample_sql(
        &req.target.profile,
        &req.target.database,
        &req.target.schema,
        &req.target.table,
        lim,
    );

    let (src_res, tgt_res) = tokio::try_join!(
        dispatcher::execute_query(&req.source.profile, Some(&req.source.database), &src_sql, lim, false, false),
        dispatcher::execute_query(&req.target.profile, Some(&req.target.database), &tgt_sql, lim, false, false),
    )?;

    let src_grid = src_res.result_sets.first();
    let tgt_grid = tgt_res.result_sets.first();

    let source_row_count = src_grid.map(|g| g.rows.len()).unwrap_or(0);
    let target_row_count = tgt_grid.map(|g| g.rows.len()).unwrap_or(0);

    // Resolve key columns (user-provided -> PKs -> first shared column)
    let mut key_cols: Vec<String> = req
        .key_columns
        .iter()
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
        .collect();
    if key_cols.is_empty() {
        for c in &src_cols {
            if c.is_primary_key && tgt_map.contains_key(&c.name.to_ascii_lowercase()) {
                key_cols.push(c.name.clone());
            }
        }
    }
    if key_cols.is_empty() {
        if let Some(first_shared) = src_cols
            .iter()
            .find(|c| tgt_map.contains_key(&c.name.to_ascii_lowercase()))
        {
            key_cols.push(first_shared.name.clone());
        }
    }

    let mut only_in_source_keys = Vec::new();
    let mut only_in_target_keys = Vec::new();
    let mut changed_cells = Vec::new();
    let mut matched_rows = 0usize;

    if let (Some(sg), Some(tg)) = (src_grid, tgt_grid) {
        let s_idx: HashMap<String, usize> = sg
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.to_ascii_lowercase(), i))
            .collect();
        let t_idx: HashMap<String, usize> = tg
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.to_ascii_lowercase(), i))
            .collect();

        let key_pairs: Vec<(usize, usize)> = key_cols
            .iter()
            .filter_map(|k| {
                let low = k.to_ascii_lowercase();
                Some((*s_idx.get(&low)?, *t_idx.get(&low)?))
            })
            .collect();

        let shared_cols: Vec<(String, usize, usize)> = sg
            .columns
            .iter()
            .enumerate()
            .filter_map(|(si, c)| {
                let ti = *t_idx.get(&c.name.to_ascii_lowercase())?;
                Some((c.name.clone(), si, ti))
            })
            .collect();

        if !key_pairs.is_empty() {
            let mut s_rows: HashMap<String, &Vec<Option<String>>> = HashMap::new();
            for r in &sg.rows {
                let k = key_pairs
                    .iter()
                    .map(|(si, _)| r.get(*si).and_then(|v| v.as_deref()).unwrap_or("NULL"))
                    .collect::<Vec<_>>()
                    .join(" | ");
                s_rows.entry(k).or_insert(r);
            }

            let mut t_rows: HashMap<String, &Vec<Option<String>>> = HashMap::new();
            for r in &tg.rows {
                let k = key_pairs
                    .iter()
                    .map(|(_, ti)| r.get(*ti).and_then(|v| v.as_deref()).unwrap_or("NULL"))
                    .collect::<Vec<_>>()
                    .join(" | ");
                t_rows.entry(k).or_insert(r);
            }

            for (k, sr) in &s_rows {
                match t_rows.get(k) {
                    None => {
                        if only_in_source_keys.len() < 100 {
                            only_in_source_keys.push(k.clone());
                        }
                    }
                    Some(tr) => {
                        let mut row_same = true;
                        for (cname, si, ti) in &shared_cols {
                            let sv = sr.get(*si).cloned().flatten();
                            let tv = tr.get(*ti).cloned().flatten();
                            if sv != tv {
                                row_same = false;
                                if changed_cells.len() < 200 {
                                    changed_cells.push(DataDiffCell {
                                        key: k.clone(),
                                        column: cname.clone(),
                                        source_val: sv,
                                        target_val: tv,
                                    });
                                }
                            }
                        }
                        if row_same {
                            matched_rows += 1;
                        }
                    }
                }
            }

            for k in t_rows.keys() {
                if !s_rows.contains_key(k) && only_in_target_keys.len() < 100 {
                    only_in_target_keys.push(k.clone());
                }
            }
        }
    }

    let migration_sql = if migration_lines.is_empty() {
        "-- Schemas are identical (0 column differences).".to_string()
    } else {
        migration_lines.join("\n")
    };

    Ok(DiffReport {
        schema_diffs,
        migration_sql,
        source_row_count,
        target_row_count,
        key_columns_used: key_cols,
        only_in_source_keys,
        only_in_target_keys,
        changed_cells,
        matched_rows,
    })
}

// ============================================================================
// 3. Interactive ER Diagram & View Lineage
// ============================================================================

fn sanitize_mermaid_id(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if out.chars().next().map_or(true, |c| c.is_ascii_digit()) {
        out.insert(0, 'T');
    }
    out
}

pub fn extract_referenced_tables_from_sql(sql: &str) -> Vec<String> {
    // Strip `--` line comments and `/* ... */` block comments before tokenizing
    let mut stripped = String::with_capacity(sql.len());
    let chars: Vec<char> = sql.chars().collect();
    let mut ci = 0;
    let mut in_sq = false;
    while ci < chars.len() {
        if !in_sq && ci + 1 < chars.len() && chars[ci] == '-' && chars[ci + 1] == '-' {
            while ci < chars.len() && chars[ci] != '\n' {
                ci += 1;
            }
            stripped.push(' ');
            continue;
        }
        if !in_sq && ci + 1 < chars.len() && chars[ci] == '/' && chars[ci + 1] == '*' {
            ci += 2;
            while ci + 1 < chars.len() && !(chars[ci] == '*' && chars[ci + 1] == '/') {
                ci += 1;
            }
            ci = (ci + 2).min(chars.len());
            stripped.push(' ');
            continue;
        }
        if chars[ci] == '\'' {
            in_sq = !in_sq;
        }
        stripped.push(chars[ci]);
        ci += 1;
    }

    let mut refs = Vec::new();
    let mut cte_names: HashSet<String> = HashSet::new();
    let tokens: Vec<&str> = stripped
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
        .filter(|t| !t.is_empty())
        .collect();

    // Detect ALL CTE names including comma-separated CTEs (`WITH a AS (...), b AS (...)`)
    let mut raw_toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in stripped.chars() {
        if matches!(ch, '(' | ')' | ',' | ';') {
            if !cur.is_empty() {
                raw_toks.push(std::mem::take(&mut cur));
            }
            raw_toks.push(ch.to_string());
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                raw_toks.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        raw_toks.push(cur);
    }
    for i in 0..raw_toks.len() {
        let prev_ok = i > 0
            && (raw_toks[i - 1].eq_ignore_ascii_case("WITH")
                || raw_toks[i - 1].eq_ignore_ascii_case("RECURSIVE")
                || raw_toks[i - 1] == ",");
        if !prev_ok {
            continue;
        }
        let cname = raw_toks[i]
            .trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`'))
            .to_ascii_lowercase();
        if cname.is_empty()
            || matches!(
                cname.as_str(),
                "select" | "from" | "where" | "with" | "recursive" | "(" | ")" | "," | ";"
            )
        {
            continue;
        }
        let mut next_i = i + 1;
        if raw_toks.get(next_i).map(String::as_str) == Some("(") {
            let mut depth = 1usize;
            next_i += 1;
            while next_i < raw_toks.len() && depth > 0 {
                if raw_toks[next_i] == "(" {
                    depth += 1;
                } else if raw_toks[next_i] == ")" {
                    depth -= 1;
                }
                next_i += 1;
            }
        }
        if raw_toks
            .get(next_i)
            .map(|t| t.eq_ignore_ascii_case("AS"))
            .unwrap_or(false)
        {
            let mut after_as = next_i + 1;
            if raw_toks
                .get(after_as)
                .map(|t| t.eq_ignore_ascii_case("NOT"))
                .unwrap_or(false)
            {
                after_as += 1;
            }
            if raw_toks
                .get(after_as)
                .map(|t| t.eq_ignore_ascii_case("MATERIALIZED"))
                .unwrap_or(false)
            {
                after_as += 1;
            }
            if raw_toks.get(after_as).map(String::as_str) == Some("(") {
                cte_names.insert(cname);
            }
        }
    }

    for i in 0..tokens.len() {
        let up = tokens[i].to_ascii_uppercase();
        if matches!(up.as_str(), "FROM" | "JOIN") {
            if let Some(raw_next) = tokens.get(i + 1) {
                let cleaned = raw_next
                    .trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`' | ';'))
                    .to_string();
                let low = cleaned.to_ascii_lowercase();
                if !low.is_empty()
                    && !matches!(low.as_str(), "select" | "lateral" | "unnest" | "values")
                {
                    let parts: Vec<String> = cleaned
                        .split('.')
                        .map(|p| {
                            p.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`'))
                                .to_ascii_lowercase()
                        })
                        .filter(|p| !p.is_empty())
                        .collect();
                    if let Some(leaf) = parts.last() {
                        if cte_names.contains(leaf) {
                            continue;
                        }
                        // Preserve schema.table precision when qualified (NEVER emit bare leaf alongside it,
                        // which would falsely link identically-named tables in OTHER schemas!)
                        if parts.len() >= 2 {
                            let qualified = format!("{}.{}", parts[parts.len() - 2], leaf);
                            if !refs.contains(&qualified) {
                                refs.push(qualified);
                            }
                        } else if !refs.contains(leaf) {
                            refs.push(leaf.clone());
                        }
                    }
                }
            }
        }
    }
    refs
}

fn fk_table_guesses(col_name: &str) -> Vec<String> {
    let clow = col_name.to_ascii_lowercase();
    let candidate_base = if let Some(b) = clow.strip_suffix("_id") {
        Some(b.to_string())
    } else if let Some(b) = clow.strip_suffix("_key") {
        Some(b.to_string())
    } else if clow.ends_with("id") && clow.len() > 3 {
        Some(clow[..clow.len() - 2].to_string())
    } else {
        None
    };

    if let Some(base) = candidate_base {
        vec![
            base.clone(),
            format!("{}s", base),
            format!("dim_{}", base),
            format!("tbl_{}", base),
            format!("vw_{}", base),
        ]
    } else {
        Vec::new()
    }
}

pub async fn build_er_lineage(
    profile: &ConnectionProfile,
    database: &str,
    max_objects: usize,
) -> Result<ErGraph, String> {
    build_er_lineage_scoped(profile, database, max_objects, None, None).await
}

pub async fn build_er_lineage_scoped(
    profile: &ConnectionProfile,
    database: &str,
    max_objects: usize,
    focus_object: Option<&str>,
    schema_filter: Option<&str>,
) -> Result<ErGraph, String> {
    let cap = max_objects.clamp(5, 250);
    let all_objects: Vec<_> = dispatcher::list_objects(profile, database)
        .await?
        .into_iter()
        .filter(|o| o.kind == "TABLE" || o.kind == "VIEW")
        .collect();

    // Build lookup indexes across ALL tables & views in the database
    let mut obj_by_id: HashMap<String, usize> = HashMap::new();
    let mut obj_by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, o) in all_objects.iter().enumerate() {
        let qid = format!("{}.{}", o.schema, o.name).to_ascii_lowercase();
        obj_by_id.insert(qid, idx);
        obj_by_name
            .entry(o.name.to_ascii_lowercase())
            .or_default()
            .push(idx);
    }

    let mut nodes: Vec<ErNode> = Vec::new();
    let mut view_ddls: Vec<(String, String)> = Vec::new();
    let mut loaded_idx: HashSet<usize> = HashSet::new();

    let focus_clean = focus_object
        .map(|s| {
            s.trim()
                .split('.')
                .map(|p| p.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`')).trim())
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(".")
                .to_ascii_lowercase()
        })
        .filter(|s| !s.is_empty());

    // Fast one-shot view DDL + bulk columns pre-fetch for Fabric & SQL Server (turns 180 sequential
    // TDS logins into 2 concurrent bulk queries — 100x speedup on ER Diagram & E2E Lineage!)
    let (preloaded_view_ddls, preloaded_cols): (
        HashMap<String, String>,
        HashMap<String, Vec<ColumnItem>>,
    ) = if matches!(profile.engine, EngineKind::Fabric | EngineKind::SqlServer) {
        let (ddls, cols) = tokio::join!(
            crate::mssql::list_all_view_definitions(profile, database),
            crate::mssql::list_all_columns(profile, database),
        );
        (ddls.unwrap_or_default(), cols.unwrap_or_default())
    } else {
        (HashMap::new(), HashMap::new())
    };

    if let Some(ref fkey) = focus_clean {
        // Locate focused object by schema.name or bare name
        let focus_idx = obj_by_id
            .get(fkey)
            .copied()
            .or_else(|| obj_by_name.get(fkey).and_then(|v| v.first().copied()));

        if let Some(root_idx) = focus_idx {
            // 1) Upstream BFS up to 6 hops from view DDLs + FK name matches
            let mut queue: std::collections::VecDeque<(usize, usize)> =
                std::collections::VecDeque::new();
            queue.push_back((root_idx, 0));
            let mut enqueued: HashSet<usize> = HashSet::new();
            enqueued.insert(root_idx);

            while let Some((idx, depth)) = queue.pop_front() {
                if loaded_idx.len() >= cap || !loaded_idx.insert(idx) {
                    continue;
                }
                let obj = &all_objects[idx];
                let node_id = format!("{}.{}", obj.schema, obj.name);
                let qid_low = node_id.to_ascii_lowercase();
                let cols = if let Some(c) = preloaded_cols.get(&qid_low) {
                    c.clone()
                } else if !preloaded_cols.is_empty() {
                    Vec::new()
                } else {
                    dispatcher::list_columns(profile, database, &obj.schema, &obj.name)
                        .await
                        .unwrap_or_default()
                };

                // If this object is a VIEW, parse upstream FROM/JOIN references recursively
                let mut node_ddl = String::new();
                if obj.kind == "VIEW" && depth < 6 {
                    let ddl_opt = preloaded_view_ddls
                        .get(&qid_low)
                        .cloned()
                        .or_else(|| preloaded_view_ddls.get(&obj.name.to_ascii_lowercase()).cloned());
                    let ddl_res = match ddl_opt {
                        Some(d) => Ok(d),
                        None => {
                            dispatcher::script_object(profile, database, &obj.schema, &obj.name, "VIEW")
                                .await
                        }
                    };
                    if let Ok(ddl) = ddl_res {
                        node_ddl = ddl.clone();
                        for r in extract_referenced_tables_from_sql(&ddl) {
                            if let Some(&target_idx) = obj_by_id.get(&r) {
                                if enqueued.insert(target_idx) {
                                    queue.push_back((target_idx, depth + 1));
                                }
                            } else if let Some(matches) = obj_by_name.get(&r) {
                                // Prefer same-schema match if multiple schemas share a table name
                                let best = matches
                                    .iter()
                                    .copied()
                                    .find(|&mi| {
                                        all_objects[mi]
                                            .schema
                                            .eq_ignore_ascii_case(&obj.schema)
                                    })
                                    .unwrap_or(matches[0]);
                                if enqueued.insert(best) {
                                    queue.push_back((best, depth + 1));
                                }
                            }
                        }
                        view_ddls.push((node_id.clone(), ddl));
                    }
                }

                // For the focused object (depth == 0), also enqueue FK-name-matched tables
                if depth == 0 {
                    for col in &cols {
                        for g in fk_table_guesses(&col.name) {
                            if let Some(matches) = obj_by_name.get(&g) {
                                let best = matches
                                    .iter()
                                    .copied()
                                    .find(|&mi| {
                                        all_objects[mi]
                                            .schema
                                            .eq_ignore_ascii_case(&obj.schema)
                                    })
                                    .unwrap_or(matches[0]);
                                if enqueued.insert(best) {
                                    queue.push_back((best, 1));
                                }
                            }
                        }
                    }
                }

                nodes.push(ErNode {
                    id: node_id,
                    schema: obj.schema.clone(),
                    name: obj.name.clone(),
                    kind: obj.kind.clone(),
                    columns: cols,
                    ddl: node_ddl,
                });
            }

            // 2) Multi-hop Downstream BFS across ALL SCHEMAS!
            //    When `preloaded_view_ddls` is populated (Fabric / SQL Server), we build a complete
            //    reverse-reference index over EVERY view in the database in memory (~1ms) so
            //    cross-schema chains (e.g. `hr.vw_employee_summary` -> `dbo.vw_finance_rollup` -> Power BI)
            //    light up 100% completely!
            if !preloaded_view_ddls.is_empty() {
                let mut ref_to_views: HashMap<String, Vec<usize>> = HashMap::new();
                for (vidx, o) in all_objects.iter().enumerate() {
                    if o.kind != "VIEW" {
                        continue;
                    }
                    let vqid = format!("{}.{}", o.schema, o.name).to_ascii_lowercase();
                    let Some(ddl) = preloaded_view_ddls
                        .get(&vqid)
                        .or_else(|| preloaded_view_ddls.get(&o.name.to_ascii_lowercase()))
                    else {
                        continue;
                    };
                    for r in extract_referenced_tables_from_sql(ddl) {
                        ref_to_views.entry(r).or_default().push(vidx);
                    }
                }

                let mut down_q: std::collections::VecDeque<(usize, usize)> =
                    std::collections::VecDeque::new();
                let mut down_seen: HashSet<usize> = HashSet::new();
                down_q.push_back((root_idx, 0));
                down_seen.insert(root_idx);

                while let Some((cur_idx, depth)) = down_q.pop_front() {
                    if depth >= 6 || loaded_idx.len() >= cap {
                        continue;
                    }
                    let cur = &all_objects[cur_idx];
                    let cur_qid = format!("{}.{}", cur.schema, cur.name).to_ascii_lowercase();
                    let cur_name = cur.name.to_ascii_lowercase();
                    let mut next_views: Vec<usize> = Vec::new();
                    if let Some(vs) = ref_to_views.get(&cur_qid) {
                        next_views.extend_from_slice(vs);
                    }
                    if let Some(vs) = ref_to_views.get(&cur_name) {
                        next_views.extend_from_slice(vs);
                    }

                    for vidx in next_views {
                        if loaded_idx.len() >= cap || !down_seen.insert(vidx) {
                            continue;
                        }
                        if loaded_idx.insert(vidx) {
                            let vobj = &all_objects[vidx];
                            let vid = format!("{}.{}", vobj.schema, vobj.name);
                            let vqid = vid.to_ascii_lowercase();
                            let ddl = preloaded_view_ddls
                                .get(&vqid)
                                .or_else(|| preloaded_view_ddls.get(&vobj.name.to_ascii_lowercase()))
                                .cloned()
                                .unwrap_or_default();
                            let cols = if let Some(c) = preloaded_cols.get(&vqid) {
                                c.clone()
                            } else if !preloaded_cols.is_empty() {
                                Vec::new()
                            } else {
                                dispatcher::list_columns(profile, database, &vobj.schema, &vobj.name)
                                    .await
                                    .unwrap_or_default()
                            };
                            view_ddls.push((vid.clone(), ddl.clone()));
                            nodes.push(ErNode {
                                id: vid,
                                schema: vobj.schema.clone(),
                                name: vobj.name.clone(),
                                kind: vobj.kind.clone(),
                                columns: cols,
                                ddl,
                            });
                        }
                        down_q.push_back((vidx, depth + 1));
                    }
                }
            } else {
                // Non-MSSQL fallback: check views across ALL schemas (prioritizing same-schema & name-similar first)
                let root_obj = &all_objects[root_idx];
                let root_name_low = root_obj.name.to_ascii_lowercase();
                let root_qid_low =
                    format!("{}.{}", root_obj.schema, root_obj.name).to_ascii_lowercase();
                let mut candidate_views: Vec<usize> = all_objects
                    .iter()
                    .enumerate()
                    .filter(|(i, o)| o.kind == "VIEW" && !loaded_idx.contains(i))
                    .map(|(i, _)| i)
                    .collect();
                candidate_views.sort_by_key(|&i| {
                    let o = &all_objects[i];
                    if o.name.to_ascii_lowercase().contains(&root_name_low) {
                        0u8
                    } else if o.schema.eq_ignore_ascii_case(&root_obj.schema) {
                        1u8
                    } else {
                        2u8
                    }
                });
                candidate_views.truncate(60);

                for vidx in candidate_views {
                    if loaded_idx.len() >= cap {
                        break;
                    }
                    let vobj = &all_objects[vidx];
                    if let Ok(ddl) =
                        dispatcher::script_object(profile, database, &vobj.schema, &vobj.name, "VIEW")
                            .await
                    {
                        let refs = extract_referenced_tables_from_sql(&ddl);
                        if refs.iter().any(|r| r == &root_qid_low || r == &root_name_low) {
                            loaded_idx.insert(vidx);
                            let vid = format!("{}.{}", vobj.schema, vobj.name);
                            let vid_low = vid.to_ascii_lowercase();
                            let cols = if let Some(c) = preloaded_cols.get(&vid_low) {
                                c.clone()
                            } else if !preloaded_cols.is_empty() {
                                Vec::new()
                            } else {
                                dispatcher::list_columns(profile, database, &vobj.schema, &vobj.name)
                                    .await
                                    .unwrap_or_default()
                            };
                            view_ddls.push((vid.clone(), ddl.clone()));
                            nodes.push(ErNode {
                                id: vid,
                                schema: vobj.schema.clone(),
                                name: vobj.name.clone(),
                                kind: vobj.kind.clone(),
                                columns: cols,
                                ddl,
                            });
                        }
                    }
                }
            }
        }
    }

    // Standard schema-filtered or whole-database mode (or fallback if focus_object wasn't found)
    if nodes.is_empty() {
        let sf = schema_filter
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let selected: Vec<_> = all_objects
            .into_iter()
            .filter(|o| match sf {
                Some(s) => o.schema.eq_ignore_ascii_case(s),
                None => true,
            })
            .take(cap)
            .collect();

        for obj in &selected {
            let node_id = format!("{}.{}", obj.schema, obj.name);
            let qid_low = node_id.to_ascii_lowercase();
            let cols = if let Some(c) = preloaded_cols.get(&qid_low) {
                c.clone()
            } else if !preloaded_cols.is_empty() {
                Vec::new()
            } else {
                dispatcher::list_columns(profile, database, &obj.schema, &obj.name)
                    .await
                    .unwrap_or_default()
            };
            let mut node_ddl = String::new();
            if obj.kind == "VIEW" {
                let qid_low = node_id.to_ascii_lowercase();
                let ddl_res = match preloaded_view_ddls
                    .get(&qid_low)
                    .or_else(|| preloaded_view_ddls.get(&obj.name.to_ascii_lowercase()))
                    .cloned()
                {
                    Some(d) => Ok(d),
                    None => {
                        dispatcher::script_object(profile, database, &obj.schema, &obj.name, "VIEW")
                            .await
                    }
                };
                if let Ok(ddl) = ddl_res {
                    node_ddl = ddl.clone();
                    view_ddls.push((node_id.clone(), ddl));
                }
            }
            nodes.push(ErNode {
                id: node_id,
                schema: obj.schema.clone(),
                name: obj.name.clone(),
                kind: obj.kind.clone(),
                columns: cols,
                ddl: node_ddl,
            });
        }
    }

    let mut edges: Vec<ErEdge> = Vec::new();
    let mut seen_edges: HashSet<String> = HashSet::new();

    // Map lowercase table/view names (both bare & schema-qualified) to node IDs
    let mut name_to_id: HashMap<String, String> = HashMap::new();
    for n in &nodes {
        name_to_id
            .entry(n.name.to_ascii_lowercase())
            .or_insert_with(|| n.id.clone());
        name_to_id.insert(n.id.to_ascii_lowercase(), n.id.clone());
    }

    // 1. Infer FK relationships: `<entity>_id`, `<entity>_key`, or `<entity>id` matching another table
    for n in &nodes {
        for col in &n.columns {
            for g in fk_table_guesses(&col.name) {
                let target_id = name_to_id
                    .get(&format!("{}.{}", n.schema.to_ascii_lowercase(), g))
                    .or_else(|| name_to_id.get(&g));
                if let Some(target_id) = target_id {
                    if target_id != &n.id {
                        let ek = format!("fk:{}->{}", n.id, target_id);
                        if seen_edges.insert(ek) {
                            edges.push(ErEdge {
                                from_id: n.id.clone(),
                                to_id: target_id.clone(),
                                kind: "fk".to_string(),
                                label: col.name.clone(),
                            });
                        }
                        break;
                    }
                }
            }
        }
    }

    // 2. View lineage edges from view DDL FROM/JOIN clauses (strict schema-qualified match first;
    //    only fall back to bare table name if the schema-qualified name does not exist in `name_to_id`)
    for (view_id, ddl) in &view_ddls {
        for ref_name in extract_referenced_tables_from_sql(ddl) {
            let resolved = name_to_id.get(&ref_name).or_else(|| {
                ref_name
                    .rsplit_once('.')
                    .and_then(|(_, leaf)| name_to_id.get(leaf))
            });
            if let Some(src_id) = resolved {
                if src_id != view_id {
                    let ek = format!("lin:{}->{}", src_id, view_id);
                    if seen_edges.insert(ek) {
                        edges.push(ErEdge {
                            from_id: src_id.clone(),
                            to_id: view_id.clone(),
                            kind: "lineage".to_string(),
                            label: "reads".to_string(),
                        });
                    }
                }
            }
        }
    }

    // Build Mermaid erDiagram
    let mut er = String::from("erDiagram\n");
    for n in &nodes {
        let mid = sanitize_mermaid_id(&n.id);
        er.push_str(&format!("  {} {{\n", mid));
        for c in n.columns.iter().take(12) {
            let clean_type = sanitize_mermaid_id(&c.data_type);
            let clean_col = sanitize_mermaid_id(&c.name);
            let pk = if c.is_primary_key { " PK" } else { "" };
            er.push_str(&format!("    {} {}{}\n", clean_type, clean_col, pk));
        }
        er.push_str("  }\n");
    }
    for e in edges.iter().filter(|e| e.kind == "fk") {
        er.push_str(&format!(
            "  {} }}o--|| {} : \"{}\"\n",
            sanitize_mermaid_id(&e.from_id),
            sanitize_mermaid_id(&e.to_id),
            e.label
        ));
    }

    // Build Mermaid lineage flowchart
    let mut lin = String::from("flowchart LR\n");
    for n in &nodes {
        let mid = sanitize_mermaid_id(&n.id);
        let shape = if n.kind == "VIEW" {
            format!("  {}([\"{} (VIEW)\"])\n", mid, n.id)
        } else {
            format!("  {}[\"{}\"]\n", mid, n.id)
        };
        lin.push_str(&shape);
    }
    for e in &edges {
        let arrow = if e.kind == "lineage" { "-->" } else { "-.->" };
        lin.push_str(&format!(
            "  {} {}|{}| {}\n",
            sanitize_mermaid_id(&e.from_id),
            arrow,
            e.label,
            sanitize_mermaid_id(&e.to_id)
        ));
    }

    Ok(ErGraph {
        database: database.to_string(),
        nodes,
        edges,
        mermaid_er: er,
        mermaid_lineage: lin,
    })
}

/// Fast upstream Lakehouse matcher (e.g. Bronze -> Silver): scans ALL tables/views in `database`
/// in one `list_objects` call and loads only objects matching any name/stem in `target_stems`
/// (plus their upstream Bronze views if any), avoiding slow column fetches on unrelated tables.
pub async fn build_er_lineage_for_targets(
    profile: &ConnectionProfile,
    database: &str,
    target_stems: &HashSet<String>,
    max_objects: usize,
) -> Result<ErGraph, String> {
    let cap = max_objects.clamp(10, 250);
    let all_objects: Vec<_> = dispatcher::list_objects(profile, database)
        .await?
        .into_iter()
        .filter(|o| o.kind == "TABLE" || o.kind == "VIEW")
        .collect();

    let (preloaded_view_ddls, preloaded_cols): (
        HashMap<String, String>,
        HashMap<String, Vec<ColumnItem>>,
    ) = if matches!(profile.engine, EngineKind::Fabric | EngineKind::SqlServer) {
        let (ddls, cols) = tokio::join!(
            crate::mssql::list_all_view_definitions(profile, database),
            crate::mssql::list_all_columns(profile, database),
        );
        (ddls.unwrap_or_default(), cols.unwrap_or_default())
    } else {
        (HashMap::new(), HashMap::new())
    };

    let mut obj_by_id: HashMap<String, usize> = HashMap::new();
    let mut obj_by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, o) in all_objects.iter().enumerate() {
        let qid = format!("{}.{}", o.schema, o.name).to_ascii_lowercase();
        obj_by_id.insert(qid, idx);
        obj_by_name
            .entry(o.name.to_ascii_lowercase())
            .or_default()
            .push(idx);
    }

    let mut selected_set: HashSet<usize> = HashSet::new();
    let mut bfs_queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for (idx, o) in all_objects.iter().enumerate() {
        if selected_set.len() >= cap {
            break;
        }
        let nlow = o.name.to_ascii_lowercase();
        let qid = format!("{}.{}", o.schema, o.name).to_ascii_lowercase();
        let stem = streamline_dax::e2e_lineage::medallion_core_stem(&o.name);
        let norm: String = o
            .name
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(|c| c.to_lowercase())
            .collect();
        if target_stems.contains(&nlow)
            || target_stems.contains(&qid)
            || (!norm.is_empty() && target_stems.contains(&norm))
            || (stem.len() >= 4 && target_stems.contains(&stem))
        {
            if selected_set.insert(idx) {
                bfs_queue.push_back(idx);
            }
        }
    }

    // Transitively pull in upstream tables & nested views referenced inside every matched VIEW's DDL!
    let mut resolved_ddls: HashMap<usize, String> = HashMap::new();
    while let Some(cur_idx) = bfs_queue.pop_front() {
        let obj = &all_objects[cur_idx];
        if obj.kind != "VIEW" {
            continue;
        }
        let qid_low = format!("{}.{}", obj.schema, obj.name).to_ascii_lowercase();
        let ddl = if let Some(d) = preloaded_view_ddls
            .get(&qid_low)
            .or_else(|| preloaded_view_ddls.get(&obj.name.to_ascii_lowercase()))
        {
            d.clone()
        } else {
            dispatcher::script_object(profile, database, &obj.schema, &obj.name, "VIEW")
                .await
                .unwrap_or_default()
        };
        if ddl.trim().is_empty() {
            continue;
        }
        for ref_name in extract_referenced_tables_from_sql(&ddl) {
            if selected_set.len() >= cap {
                break;
            }
            if let Some(&ref_idx) = obj_by_id.get(&ref_name) {
                if selected_set.insert(ref_idx) {
                    bfs_queue.push_back(ref_idx);
                }
            } else {
                let bare = ref_name.rsplit('.').next().unwrap_or(&ref_name);
                if let Some(indices) = obj_by_name.get(bare) {
                    for &ref_idx in indices {
                        if selected_set.len() >= cap {
                            break;
                        }
                        if selected_set.insert(ref_idx) {
                            bfs_queue.push_back(ref_idx);
                        }
                    }
                }
            }
        }
        resolved_ddls.insert(cur_idx, ddl);
    }

    let mut matched_indices: Vec<usize> = selected_set.into_iter().collect();
    matched_indices.sort_by(|&a, &b| {
        all_objects[a]
            .name
            .to_ascii_lowercase()
            .cmp(&all_objects[b].name.to_ascii_lowercase())
    });

    let mut nodes: Vec<ErNode> = Vec::new();
    let mut edges: Vec<ErEdge> = Vec::new();
    let mut name_to_id: HashMap<String, String> = HashMap::new();
    let mut view_ddls: Vec<(String, String)> = Vec::new();

    for idx in matched_indices {
        let obj = &all_objects[idx];
        let node_id = format!("{}.{}", obj.schema, obj.name);
        let qid_low = node_id.to_ascii_lowercase();
        let cols = if let Some(c) = preloaded_cols.get(&qid_low) {
            c.clone()
        } else if !preloaded_cols.is_empty() {
            Vec::new()
        } else {
            dispatcher::list_columns(profile, database, &obj.schema, &obj.name)
                .await
                .unwrap_or_default()
        };
        let mut node_ddl = String::new();
        if obj.kind == "VIEW" {
            if let Some(d) = resolved_ddls.get(&idx).or_else(|| {
                preloaded_view_ddls
                    .get(&qid_low)
                    .or_else(|| preloaded_view_ddls.get(&obj.name.to_ascii_lowercase()))
            }) {
                node_ddl = d.clone();
                view_ddls.push((node_id.clone(), d.clone()));
            }
        }
        name_to_id
            .entry(obj.name.to_ascii_lowercase())
            .or_insert_with(|| node_id.clone());
        name_to_id.insert(qid_low, node_id.clone());
        nodes.push(ErNode {
            id: node_id,
            schema: obj.schema.clone(),
            name: obj.name.clone(),
            kind: obj.kind.clone(),
            columns: cols,
            ddl: node_ddl,
        });
    }

    let mut seen_edges: HashSet<String> = HashSet::new();
    for (view_id, ddl) in &view_ddls {
        for ref_name in extract_referenced_tables_from_sql(ddl) {
            let resolved = name_to_id.get(&ref_name).or_else(|| {
                ref_name
                    .rsplit_once('.')
                    .and_then(|(_, leaf)| name_to_id.get(leaf))
            });
            if let Some(src_id) = resolved {
                if src_id != view_id {
                    let ek = format!("lin:{}->{}", src_id, view_id);
                    if seen_edges.insert(ek) {
                        edges.push(ErEdge {
                            from_id: src_id.clone(),
                            to_id: view_id.clone(),
                            kind: "lineage".to_string(),
                            label: "reads".to_string(),
                        });
                    }
                }
            }
        }
    }

    Ok(ErGraph {
        database: database.to_string(),
        nodes,
        edges,
        mermaid_er: String::new(),
        mermaid_lineage: String::new(),
    })
}

// ============================================================================
// 4. Cross-Engine Federation via Embedded DuckDB
// ============================================================================

fn validate_alias(alias: &str) -> Result<String, String> {
    let trimmed = alias.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(format!(
            "Invalid federation table alias '{}': use letters, digits, and underscores only.",
            alias
        ));
    }
    Ok(trimmed.to_string())
}

fn infer_duck_col_type(grid: &ResultSetGrid, col_idx: usize) -> &'static str {
    let mut seen_any = false;
    let mut all_int = true;
    let mut all_float = true;
    let mut all_bool = true;

    for row in grid.rows.iter().take(500) {
        if let Some(val) = row.get(col_idx).and_then(|c| c.as_deref()) {
            let t = val.trim();
            if t.is_empty() {
                continue;
            }
            seen_any = true;
            if t.parse::<i64>().is_err() {
                all_int = false;
            }
            if t.parse::<f64>().ok().filter(|f| f.is_finite()).is_none() {
                all_float = false;
            }
            if !matches!(t.to_ascii_lowercase().as_str(), "true" | "false") {
                all_bool = false;
            }
        }
    }

    if !seen_any {
        "VARCHAR"
    } else if all_bool {
        "BOOLEAN"
    } else if all_int {
        "BIGINT"
    } else if all_float {
        "DOUBLE"
    } else {
        "VARCHAR"
    }
}

pub async fn run_federated_query(req: &FederationRequest) -> Result<QueryResultPayload, String> {
    let start = Instant::now();
    if req.sources.is_empty() {
        return Err("Add at least one federation source table/query.".to_string());
    }
    if req.federated_sql.trim().is_empty() {
        return Err("Enter a DuckDB federated SQL query to run across your sources.".to_string());
    }

    // 1. Fetch each source from its native engine
    let mut materialized: Vec<(String, ResultSetGrid)> = Vec::with_capacity(req.sources.len());
    for src in &req.sources {
        let alias = validate_alias(&src.alias)?;
        let db_opt = if src.database.trim().is_empty() {
            None
        } else {
            Some(src.database.as_str())
        };
        let lim = src.max_rows.clamp(1, 50_000);
        let payload = dispatcher::execute_query(&src.profile, db_opt, &src.sql, lim, false, false)
            .await
            .map_err(|e| format!("Source '{}' ({}) failed: {}", alias, src.profile.name, e))?;
        let grid = payload
            .result_sets
            .into_iter()
            .next()
            .ok_or_else(|| format!("Source '{}' returned no result rows.", alias))?;
        materialized.push((alias, grid));
    }

    // 2. Load into in-memory DuckDB and execute federated SQL on a blocking thread
    //    Strictly enforce read-only SQL AND disable DuckDB external filesystem/extension access!
    let fed_sql = req.federated_sql.clone();
    if !crate::ai::is_read_only_sql(&fed_sql) {
        return Err("Federated queries must be read-only SELECT / WITH statements.".into());
    }
    let max_rows = req.max_rows.clamp(1, 50_000);
    tokio::task::spawn_blocking(move || {
        let conn = DuckConn::open_in_memory()
            .map_err(|e| format!("DuckDB federation init failed: {}", e))?;
        conn.execute_batch(
            "SET enable_external_access = false; SET allow_community_extensions = false; SET autoinstall_known_extensions = false;",
        )
        .map_err(|e| format!("DuckDB federation sandbox hardening failed: {}", e))?;

        let mut load_summary = Vec::new();
        for (alias, grid) in &materialized {
            if grid.columns.is_empty() {
                continue;
            }
            let col_types: Vec<&str> = (0..grid.columns.len())
                .map(|i| infer_duck_col_type(grid, i))
                .collect();
            let col_defs: Vec<String> = grid
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| format!("\"{}\" {}", c.name.replace('"', "\"\""), col_types[i]))
                .collect();
            let create_sql = format!("CREATE TABLE \"{}\" ({})", alias, col_defs.join(", "));
            conn.execute(&create_sql, [])
                .map_err(|e| format!("Federation CREATE TABLE '{}' failed: {}", alias, e))?;

            let placeholders = vec!["?"; grid.columns.len()].join(", ");
            let insert_sql = format!("INSERT INTO \"{}\" VALUES ({})", alias, placeholders);
            let mut insert_stmt = conn
                .prepare(&insert_sql)
                .map_err(|e| format!("Federation prepare '{}' failed: {}", alias, e))?;

            for row in &grid.rows {
                let vals: Vec<duckdb::types::Value> = row
                    .iter()
                    .enumerate()
                    .map(|(i, cell)| match cell.as_deref() {
                        None => duckdb::types::Value::Null,
                        Some(s) => match col_types.get(i).copied().unwrap_or("VARCHAR") {
                            "BIGINT" => s
                                .trim()
                                .parse::<i64>()
                                .map(duckdb::types::Value::BigInt)
                                .unwrap_or(duckdb::types::Value::Null),
                            "DOUBLE" => s
                                .trim()
                                .parse::<f64>()
                                .map(duckdb::types::Value::Double)
                                .unwrap_or(duckdb::types::Value::Null),
                            "BOOLEAN" => duckdb::types::Value::Boolean(s.trim().eq_ignore_ascii_case("true")),
                            _ => duckdb::types::Value::Text(s.to_string()),
                        },
                    })
                    .collect();
                insert_stmt
                    .execute(duckdb::params_from_iter(vals))
                    .map_err(|e| format!("Federation insert row failed: {}", e))?;
            }
            load_summary.push(format!("{} ({} rows)", alias, grid.rows.len()));
        }

        let mut stmt = conn
            .prepare(fed_sql.trim())
            .map_err(|e| format!("Federated SQL error: {}", e))?;
        let mut rows_iter = stmt
            .query([])
            .map_err(|e| format!("Federated query failed: {}", e))?;

        let mut cols: Vec<ColumnDef> = Vec::new();
        let mut out_rows: Vec<Vec<Option<String>>> = Vec::new();
        let mut total = 0usize;

        while let Some(row) = rows_iter.next().map_err(|e| e.to_string())? {
            if cols.is_empty() {
                let s = row.as_ref();
                for i in 0..s.column_count() {
                    cols.push(ColumnDef {
                        name: s.column_name(i).map(|x| x.to_string()).unwrap_or_else(|_| format!("col_{}", i)),
                        data_type: s.column_type(i).to_string(),
                    });
                }
            }
            total += 1;
            if out_rows.len() < max_rows {
                let mut line = Vec::with_capacity(cols.len());
                for i in 0..cols.len() {
                    let v = row.get_ref(i).ok().and_then(|vr| match vr {
                        duckdb::types::ValueRef::Null => None,
                        duckdb::types::ValueRef::Boolean(b) => Some(b.to_string()),
                        duckdb::types::ValueRef::TinyInt(n) => Some(n.to_string()),
                        duckdb::types::ValueRef::SmallInt(n) => Some(n.to_string()),
                        duckdb::types::ValueRef::Int(n) => Some(n.to_string()),
                        duckdb::types::ValueRef::BigInt(n) => Some(n.to_string()),
                        duckdb::types::ValueRef::HugeInt(n) => Some(n.to_string()),
                        duckdb::types::ValueRef::Float(f) => Some(f.to_string()),
                        duckdb::types::ValueRef::Double(f) => Some(f.to_string()),
                        duckdb::types::ValueRef::Decimal(d) => Some(d.to_string()),
                        duckdb::types::ValueRef::Text(b) => Some(String::from_utf8_lossy(b).to_string()),
                        other => Some(format!("{:?}", other)),
                    });
                    line.push(v);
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
                text: format!(
                    "Cross-Engine DuckDB Federation completed ({} rows) in {} ms. Sources loaded: {}",
                    total,
                    elapsed,
                    load_summary.join(", ")
                ),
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
    })
    .await
    .map_err(|e| format!("Federation task failed: {}", e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AuthMode, DiffTarget, FederationSource};

    fn make_local_profile(engine: EngineKind, path: &std::path::Path) -> ConnectionProfile {
        ConnectionProfile {
            id: format!("test-{}", uuid::Uuid::new_v4()),
            name: format!("{:?} Test", engine),
            group: String::new(),
            engine,
            auth_mode: AuthMode::LocalFile,
            host: String::new(),
            port: 0,
            database: "main".to_string(),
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
            file_path: path.to_string_lossy().to_string(),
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
        }
    }

    #[test]
    fn column_profiler_computes_nulls_distincts_numeric_stats_and_top_values() {
        let grid = ResultSetGrid {
            columns: vec![
                ColumnDef { name: "amount".into(), data_type: "DOUBLE".into() },
                ColumnDef { name: "region".into(), data_type: "VARCHAR".into() },
            ],
            rows: vec![
                vec![Some("10".into()), Some("AU".into())],
                vec![Some("20".into()), Some("AU".into())],
                vec![Some("30".into()), Some("NZ".into())],
                vec![None, None],
            ],
            truncated: false,
            total_rows_read: 4,
        };
        let rep = profile_result_grid("sales", &grid);
        assert_eq!(rep.row_count, 4);
        assert_eq!(rep.columns[0].null_count, 1);
        assert_eq!(rep.columns[0].min_val.as_deref(), Some("10"));
        assert_eq!(rep.columns[0].max_val.as_deref(), Some("30"));
        assert!((rep.columns[0].avg_val.unwrap() - 20.0).abs() < 1e-6);
        assert_eq!(rep.columns[1].top_values[0].value, "AU");
        assert_eq!(rep.columns[1].top_values[0].count, 2);
    }

    #[tokio::test]
    async fn cross_engine_diff_er_lineage_and_duckdb_federation() {
        let duck_path = std::env::temp_dir().join(format!("p_duck_{}.duckdb", uuid::Uuid::new_v4()));
        let sq_path = std::env::temp_dir().join(format!("p_sq_{}.sqlite", uuid::Uuid::new_v4()));
        let duck = make_local_profile(EngineKind::Duckdb, &duck_path);
        let sq = make_local_profile(EngineKind::Sqlite, &sq_path);

        dispatcher::execute_query(
            &duck,
            None,
            "CREATE TABLE customers (id INTEGER, name VARCHAR); \
             CREATE TABLE orders (id INTEGER, customer_id INTEGER, amount DOUBLE); \
             INSERT INTO customers VALUES (1, 'Alice'), (2, 'Bob'); \
             INSERT INTO orders VALUES (10, 1, 100.0), (11, 2, 250.0); \
             CREATE VIEW vw_order_totals AS SELECT c.name, SUM(o.amount) AS total FROM orders o JOIN customers c ON o.customer_id = c.id GROUP BY c.name;",
            100,
            false,
            false,
        )
        .await
        .unwrap();

        dispatcher::execute_query(
            &sq,
            None,
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT, tier TEXT); \
             INSERT INTO customers VALUES (1, 'Alice', 'Gold'), (2, 'Robert', 'Silver'), (3, 'Cara', 'Bronze');",
            100,
            false,
            false,
        )
        .await
        .unwrap();

        // 1. Cross-engine Schema & Data Diff (DuckDB vs SQLite!)
        let diff = compare_tables(&DiffRequest {
            source: DiffTarget { profile: duck.clone(), database: String::new(), schema: "main".into(), table: "customers".into() },
            target: DiffTarget { profile: sq.clone(), database: "main".into(), schema: "main".into(), table: "customers".into() },
            key_columns: vec!["id".into()],
            sample_limit: 500,
        })
        .await
        .unwrap();
        assert_eq!(diff.source_row_count, 2);
        assert_eq!(diff.target_row_count, 3);
        assert!(diff.only_in_target_keys.contains(&"3".to_string()));
        assert!(diff.changed_cells.iter().any(|c| c.key == "2" && c.column == "name"));

        // 2. ER Diagram & View Lineage on DuckDB (full + focused on single view)
        let er = build_er_lineage(&duck, "", 20).await.unwrap();
        assert!(er.nodes.len() >= 3);
        assert!(er.edges.iter().any(|e| e.kind == "fk"));
        assert!(er.edges.iter().any(|e| e.kind == "lineage"));
        assert!(er.mermaid_er.contains("erDiagram"));

        let focused = build_er_lineage_scoped(&duck, "", 20, Some("main.vw_order_totals"), None)
            .await
            .unwrap();
        assert_eq!(focused.nodes[0].name, "vw_order_totals");
        assert!(focused.nodes.iter().any(|n| n.name == "customers"));
        assert!(focused.nodes.iter().any(|n| n.name == "orders"));
        assert!(focused.edges.iter().any(|e| e.kind == "lineage"));

        // 3. Cross-Engine Federation (JOIN DuckDB orders + SQLite customers tier in one SQL query!)
        let fed = run_federated_query(&FederationRequest {
            sources: vec![
                FederationSource {
                    alias: "duck_orders".into(),
                    profile: duck.clone(),
                    database: String::new(),
                    sql: "SELECT id, customer_id, amount FROM orders".into(),
                    max_rows: 1000,
                },
                FederationSource {
                    alias: "sqlite_tiers".into(),
                    profile: sq.clone(),
                    database: "main".into(),
                    sql: "SELECT id, tier FROM customers".into(),
                    max_rows: 1000,
                },
            ],
            federated_sql: "SELECT t.tier, SUM(o.amount) AS rev FROM duck_orders o JOIN sqlite_tiers t ON o.customer_id = t.id GROUP BY t.tier ORDER BY rev DESC".into(),
            max_rows: 100,
        })
        .await
        .unwrap();
        assert_eq!(fed.result_sets[0].rows.len(), 2);
        assert_eq!(fed.result_sets[0].rows[0][0].as_deref(), Some("Silver"));
        assert_eq!(fed.result_sets[0].rows[0][1].as_deref(), Some("250"));

        let _ = std::fs::remove_file(&duck_path);
        let _ = std::fs::remove_file(&sq_path);
    }

    #[test]
    fn profiler_handles_multibyte_utf8_without_panicking() {
        let long_emoji = "🎉".repeat(40); // 160 bytes, 40 chars
        let long_mixed = format!("{}—{}", "café ".repeat(25), "日本語".repeat(15));
        let grid = ResultSetGrid {
            columns: vec![ColumnDef {
                name: "note".into(),
                data_type: "varchar".into(),
            }],
            rows: vec![vec![Some(long_emoji)], vec![Some(long_mixed)]],
            truncated: false,
            total_rows_read: 2,
        };
        let rep = profile_result_grid("utf8_test", &grid);
        assert_eq!(rep.columns.len(), 1);
        assert_eq!(rep.columns[0].top_values.len(), 2);
    }

    #[test]
    fn sql_view_refs_preserve_schema_qualification_and_exclude_comma_ctes() {
        let ddl = r#"
            WITH first_cte AS (
                SELECT product_id FROM sales.fact_orders
            ),
            second_cte AS (
                SELECT product_id FROM first_cte
            )
            SELECT s.product_id
            FROM second_cte s
            LEFT JOIN sales.dim_product p ON s.product_id = p.product_id
        "#;
        let refs = extract_referenced_tables_from_sql(ddl);
        assert!(refs.contains(&"sales.fact_orders".to_string()));
        assert!(refs.contains(&"sales.dim_product".to_string()));
        assert!(
            !refs.contains(&"dim_product".to_string()),
            "Must NOT emit unqualified bare table name when schema-qualified: {:?}",
            refs
        );
        assert!(!refs.contains(&"first_cte".to_string()));
        assert!(!refs.contains(&"second_cte".to_string()));
    }
}
