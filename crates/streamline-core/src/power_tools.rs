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

// Zero requests the complete catalog. Never preallocate from a user-supplied
// budget. The object index and visited sets bound traversal, including cycles.
fn object_budget(max_objects: usize) -> usize {
    if max_objects == 0 { usize::MAX } else { max_objects }
}

const MAX_CONCURRENT_METADATA_FETCHES: usize = 8;

fn er_coverage_warnings(
    nodes: &[ErNode],
    available: usize,
    budget: usize,
    missing_view_definitions: usize,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if budget > 0 && nodes.len() == budget && available > budget {
        warnings.push(format!(
            "Reached the selected limit of {budget} SQL objects. Choose All (0) to include any remaining dependencies."
        ));
    }
    if missing_view_definitions > 0 {
        warnings.push(format!(
            "Could not read {missing_view_definitions} view definition(s). Some dependencies may be missing."
        ));
    }
    let empty = nodes.iter().filter(|n| n.columns.is_empty()).count();
    if empty > 0 {
        warnings.push(format!("{empty} SQL object(s) returned no column metadata."));
    }
    warnings
}

/// Resolve a lowercased SQL table/view reference (`schema.table` or bare `table`) against the
/// full catalog with strict schema semantics:
/// - Explicit schema (`schema.table`) requires an exact match (never falls back to another schema).
/// - Bare name prefers the referencing view's schema first, then a unique match across schemas;
///   ambiguous multi-schema bare names return `None`.
fn resolve_sql_ref_idx(
    ref_name: &str,
    referencing_schema: &str,
    obj_by_id: &HashMap<String, usize>,
    obj_by_name: &HashMap<String, Vec<usize>>,
) -> Option<usize> {
    if ref_name.contains('.') {
        return obj_by_id.get(ref_name).copied();
    }
    if !referencing_schema.is_empty() {
        let same_schema_id = format!("{}.{}", referencing_schema.to_ascii_lowercase(), ref_name);
        if let Some(&idx) = obj_by_id.get(&same_schema_id) {
            return Some(idx);
        }
    }
    match obj_by_name.get(ref_name).map(Vec::as_slice) {
        Some([only]) => Some(*only),
        _ => None,
    }
}

fn lookup_preloaded_view_ddl<'a>(
    preloaded_view_ddls: &'a HashMap<String, String>,
    schema: &str,
    name: &str,
    obj_by_name: &HashMap<String, Vec<usize>>,
) -> Option<&'a String> {
    let qid_low = format!("{}.{}", schema, name).to_ascii_lowercase();
    if let Some(ddl) = preloaded_view_ddls.get(&qid_low) {
        return Some(ddl);
    }
    let name_low = name.to_ascii_lowercase();
    if obj_by_name.get(&name_low).is_some_and(|v| v.len() == 1) {
        return preloaded_view_ddls.get(&name_low);
    }
    None
}

pub async fn build_er_lineage(
    profile: &ConnectionProfile,
    database: &str,
    max_objects: usize,
) -> Result<ErGraph, String> {
    build_er_lineage_scoped(profile, database, max_objects, None, None).await
}

#[derive(Default)]
pub(crate) struct ErCatalog {
    pub(crate) objects: Vec<crate::models::ObjectItem>,
    pub(crate) views: HashMap<String, String>,
    pub(crate) columns: HashMap<String, Vec<ColumnItem>>,
}

async fn load_er_catalog(profile: &ConnectionProfile, database: &str) -> Result<ErCatalog, String> {
    // Opening the same DuckDB file concurrently for every view can lose
    // definitions to file locks on Windows. Keep a single catalog snapshot.
    if profile.engine == EngineKind::Duckdb {
        let profile = profile.clone();
        let db = database.to_owned();
        return tokio::task::spawn_blocking(move || {
            crate::duckdb_engine::lineage_catalog(&profile, &db)
        })
        .await
        .map_err(|e| format!("DuckDB catalog task failed: {e}"))?;
    }
    // Glue GetTables includes columns. Fetching each table separately would
    // download the entire database catalog again for every table.
    if profile.engine == EngineKind::Athena {
        let profile = profile.clone();
        let db = database.to_owned();
        let (objects, columns) =
            tokio::task::spawn_blocking(move || crate::athena::lineage_catalog(&profile, &db))
                .await
                .map_err(|e| format!("Athena catalog task failed: {e}"))??;
        return Ok(ErCatalog {
            objects,
            columns,
            views: HashMap::new(),
        });
    }
    let objects = dispatcher::list_objects(profile, database)
        .await?
        .into_iter()
        .filter(|o| o.kind == "TABLE" || o.kind == "VIEW")
        .collect();
    let (views, columns) = if matches!(profile.engine, EngineKind::Fabric | EngineKind::SqlServer) {
        let (ddls, cols) = tokio::join!(
            crate::mssql::list_all_view_definitions(profile, database),
            crate::mssql::list_all_columns(profile, database),
        );
        (ddls.unwrap_or_default(), cols.unwrap_or_default())
    } else {
        (HashMap::new(), HashMap::new())
    };
    Ok(ErCatalog {
        objects,
        views,
        columns,
    })
}

pub async fn build_er_lineage_scoped(
    profile: &ConnectionProfile,
    database: &str,
    max_objects: usize,
    focus_object: Option<&str>,
    schema_filter: Option<&str>,
) -> Result<ErGraph, String> {
    let cap = object_budget(max_objects);
    let ErCatalog { objects: all_objects, views: preloaded_view_ddls, columns: preloaded_cols } =
        load_er_catalog(profile, database).await?;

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
    let mut view_ddls: Vec<(usize, String, String)> = Vec::new();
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

    let mut view_ddl_cache: HashMap<usize, String> = HashMap::new();
    if !preloaded_view_ddls.is_empty() {
        for (vidx, o) in all_objects.iter().enumerate() {
            if o.kind == "VIEW" {
                if let Some(ddl) =
                    lookup_preloaded_view_ddl(&preloaded_view_ddls, &o.schema, &o.name, &obj_by_name)
                {
                    view_ddl_cache.insert(vidx, ddl.clone());
                }
            }
        }
    }

    if let Some(ref fkey) = focus_clean {
        // Locate focused object by exact schema.name, or bare name (schema_filter first, then unique)
        let focus_idx = resolve_sql_ref_idx(
            fkey,
            schema_filter.map(str::trim).unwrap_or(""),
            &obj_by_id,
            &obj_by_name,
        );

        if let Some(root_idx) = focus_idx {
            // 1) Upstream BFS from view DDLs + FK name matches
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
                if obj.kind == "VIEW" {
                    let ddl = match view_ddl_cache.get(&idx).cloned() {
                        Some(d) => d,
                        None => {
                            let fetched = dispatcher::script_object(
                                profile,
                                database,
                                &obj.schema,
                                &obj.name,
                                "VIEW",
                            )
                            .await
                            .unwrap_or_default();
                            view_ddl_cache.insert(idx, fetched.clone());
                            fetched
                        }
                    };
                    if !ddl.trim().is_empty() {
                        node_ddl = ddl.clone();
                        for r in extract_referenced_tables_from_sql(&ddl) {
                            if let Some(target_idx) =
                                resolve_sql_ref_idx(&r, &obj.schema, &obj_by_id, &obj_by_name)
                            {
                                if enqueued.insert(target_idx) {
                                    queue.push_back((target_idx, depth + 1));
                                }
                            }
                        }
                        view_ddls.push((idx, node_id.clone(), ddl));
                    }
                }

                // For the focused object (depth == 0), also enqueue FK-name-matched tables
                if depth == 0 {
                    for col in &cols {
                        for g in fk_table_guesses(&col.name) {
                            if let Some(best) =
                                resolve_sql_ref_idx(&g, &obj.schema, &obj_by_id, &obj_by_name)
                            {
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

            // 2) Unified Multi-Hop Downstream BFS across ALL SCHEMAS (bulk + fallback):
            //    Load any missing view DDLs once with bounded concurrency, build a schema-accurate
            //    reverse dependency index, and traverse downstream with visited BFS.
            if loaded_idx.len() < cap {
                let missing_view_indices: Vec<usize> = all_objects
                    .iter()
                    .enumerate()
                    .filter(|(vidx, o)| o.kind == "VIEW" && !view_ddl_cache.contains_key(vidx))
                    .map(|(vidx, _)| vidx)
                    .collect();

                if !missing_view_indices.is_empty() {
                    let mut join_set: tokio::task::JoinSet<(usize, String)> =
                        tokio::task::JoinSet::new();
                    for vidx in missing_view_indices {
                        if join_set.len() >= MAX_CONCURRENT_METADATA_FETCHES {
                            if let Some(Ok((done_idx, ddl))) = join_set.join_next().await {
                                view_ddl_cache.insert(done_idx, ddl);
                            }
                        }
                        let p = profile.clone();
                        let db = database.to_string();
                        let sch = all_objects[vidx].schema.clone();
                        let nm = all_objects[vidx].name.clone();
                        join_set.spawn(async move {
                            let ddl = dispatcher::script_object(&p, &db, &sch, &nm, "VIEW")
                                .await
                                .unwrap_or_default();
                            (vidx, ddl)
                        });
                    }
                    while let Some(res) = join_set.join_next().await {
                        if let Ok((done_idx, ddl)) = res {
                            view_ddl_cache.insert(done_idx, ddl);
                        }
                    }
                }

                let mut dep_to_views: HashMap<usize, Vec<usize>> = HashMap::new();
                for (vidx, o) in all_objects.iter().enumerate() {
                    if o.kind != "VIEW" {
                        continue;
                    }
                    let Some(ddl) = view_ddl_cache.get(&vidx).filter(|d| !d.trim().is_empty())
                    else {
                        continue;
                    };
                    for r in extract_referenced_tables_from_sql(ddl) {
                        if let Some(src_idx) =
                            resolve_sql_ref_idx(&r, &o.schema, &obj_by_id, &obj_by_name)
                        {
                            if src_idx != vidx {
                                dep_to_views.entry(src_idx).or_default().push(vidx);
                            }
                        }
                    }
                }
                for dependents in dep_to_views.values_mut() {
                    dependents.sort_by(|&a, &b| {
                        all_objects[a]
                            .schema
                            .to_ascii_lowercase()
                            .cmp(&all_objects[b].schema.to_ascii_lowercase())
                            .then_with(|| {
                                all_objects[a]
                                    .name
                                    .to_ascii_lowercase()
                                    .cmp(&all_objects[b].name.to_ascii_lowercase())
                            })
                    });
                    dependents.dedup();
                }

                let mut down_q: std::collections::VecDeque<usize> =
                    std::collections::VecDeque::new();
                let mut down_seen: HashSet<usize> = HashSet::new();
                let mut new_downstream_indices: Vec<usize> = Vec::new();
                down_q.push_back(root_idx);
                down_seen.insert(root_idx);

                while let Some(cur_idx) = down_q.pop_front() {
                    if loaded_idx.len() >= cap {
                        break;
                    }
                    let Some(next_views) = dep_to_views.get(&cur_idx) else {
                        continue;
                    };
                    for &vidx in next_views {
                        if !down_seen.insert(vidx) {
                            continue;
                        }
                        if !loaded_idx.contains(&vidx) {
                            if loaded_idx.len() >= cap {
                                break;
                            }
                            loaded_idx.insert(vidx);
                            new_downstream_indices.push(vidx);
                        }
                        down_q.push_back(vidx);
                    }
                }

                let mut fetched_down_cols: HashMap<usize, Vec<ColumnItem>> = HashMap::new();
                if preloaded_cols.is_empty() && !new_downstream_indices.is_empty() {
                    let mut join_set: tokio::task::JoinSet<(usize, Vec<ColumnItem>)> =
                        tokio::task::JoinSet::new();
                    for &vidx in &new_downstream_indices {
                        if join_set.len() >= MAX_CONCURRENT_METADATA_FETCHES {
                            if let Some(Ok((done_idx, cols))) = join_set.join_next().await {
                                fetched_down_cols.insert(done_idx, cols);
                            }
                        }
                        let p = profile.clone();
                        let db = database.to_string();
                        let sch = all_objects[vidx].schema.clone();
                        let nm = all_objects[vidx].name.clone();
                        join_set.spawn(async move {
                            let cols = dispatcher::list_columns(&p, &db, &sch, &nm)
                                .await
                                .unwrap_or_default();
                            (vidx, cols)
                        });
                    }
                    while let Some(res) = join_set.join_next().await {
                        if let Ok((done_idx, cols)) = res {
                            fetched_down_cols.insert(done_idx, cols);
                        }
                    }
                }

                for vidx in new_downstream_indices {
                    let vobj = &all_objects[vidx];
                    let vid = format!("{}.{}", vobj.schema, vobj.name);
                    let vqid = vid.to_ascii_lowercase();
                    let ddl = view_ddl_cache.get(&vidx).cloned().unwrap_or_default();
                    let cols = if let Some(c) = preloaded_cols.get(&vqid) {
                        c.clone()
                    } else if !preloaded_cols.is_empty() {
                        Vec::new()
                    } else {
                        fetched_down_cols.remove(&vidx).unwrap_or_default()
                    };
                    if !ddl.trim().is_empty() {
                        view_ddls.push((vidx, vid.clone(), ddl.clone()));
                    }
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

    // Standard schema-filtered or whole-database mode (or fallback if focus_object wasn't found)
    let missed_focus = nodes.is_empty() && focus_clean.is_some();
    if nodes.is_empty() {
        let sf = schema_filter
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let selected_indices: Vec<usize> = all_objects
            .iter()
            .enumerate()
            .filter(|(_, o)| match sf {
                Some(s) => o.schema.eq_ignore_ascii_case(s),
                None => true,
            })
            .take(cap)
            .map(|(i, _)| i)
            .collect();

        for idx in selected_indices {
            loaded_idx.insert(idx);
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
                let ddl = match view_ddl_cache.get(&idx).cloned() {
                    Some(d) => d,
                    None => {
                        let fetched = dispatcher::script_object(
                            profile,
                            database,
                            &obj.schema,
                            &obj.name,
                            "VIEW",
                        )
                        .await
                        .unwrap_or_default();
                        view_ddl_cache.insert(idx, fetched.clone());
                        fetched
                    }
                };
                if !ddl.trim().is_empty() {
                    node_ddl = ddl.clone();
                    view_ddls.push((idx, node_id.clone(), ddl));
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

    // 1. Infer FK relationships: `<entity>_id`, `<entity>_key`, or `<entity>id` matching another table
    for n in &nodes {
        for col in &n.columns {
            for g in fk_table_guesses(&col.name) {
                if let Some(target_idx) =
                    resolve_sql_ref_idx(&g, &n.schema, &obj_by_id, &obj_by_name)
                {
                    if loaded_idx.contains(&target_idx) {
                        let target_obj = &all_objects[target_idx];
                        let target_id = format!("{}.{}", target_obj.schema, target_obj.name);
                        if target_id != n.id {
                            let ek = format!("fk:{}->{}", n.id, target_id);
                            if seen_edges.insert(ek) {
                                edges.push(ErEdge {
                                    from_id: n.id.clone(),
                                    to_id: target_id,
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
    }

    // 2. View lineage edges using strict schema-aware SQL reference resolution.
    for (view_idx, view_id, ddl) in &view_ddls {
        let view_schema = &all_objects[*view_idx].schema;
        for ref_name in extract_referenced_tables_from_sql(ddl) {
            if let Some(src_idx) =
                resolve_sql_ref_idx(&ref_name, view_schema, &obj_by_id, &obj_by_name)
            {
                if src_idx != *view_idx && loaded_idx.contains(&src_idx) {
                    let src_obj = &all_objects[src_idx];
                    let src_id = format!("{}.{}", src_obj.schema, src_obj.name);
                    let ek = format!("lin:{}->{}", src_id, view_id);
                    if seen_edges.insert(ek) {
                        edges.push(ErEdge {
                            from_id: src_id,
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
        for c in &n.columns {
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

    let available = all_objects.iter().filter(|o| {
        (focus_clean.is_some() && !missed_focus)
            || schema_filter.map(str::trim).filter(|s| !s.is_empty())
                .is_none_or(|schema| o.schema.eq_ignore_ascii_case(schema))
    }).count();
    let missing_views = view_ddl_cache.values().filter(|ddl| ddl.trim().is_empty()).count();
    let mut warnings = er_coverage_warnings(&nodes, available, max_objects, missing_views);
    if missed_focus {
        warnings.push("The focus was missing or ambiguous. Showing the catalog. Choose a schema-qualified name.".into());
    }
    Ok(ErGraph {
        database: database.to_string(),
        warnings,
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
    let cap = object_budget(max_objects);
    let ErCatalog { objects: all_objects, views: preloaded_view_ddls, columns: preloaded_cols } =
        load_er_catalog(profile, database).await?;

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
        let ddl = if let Some(d) =
            lookup_preloaded_view_ddl(&preloaded_view_ddls, &obj.schema, &obj.name, &obj_by_name)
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
            if let Some(ref_idx) =
                resolve_sql_ref_idx(&ref_name, &obj.schema, &obj_by_id, &obj_by_name)
            {
                if selected_set.insert(ref_idx) {
                    bfs_queue.push_back(ref_idx);
                }
            }
        }
        resolved_ddls.insert(cur_idx, ddl);
    }

    let mut matched_indices: Vec<usize> = selected_set.iter().copied().collect();
    matched_indices.sort_by(|&a, &b| {
        all_objects[a]
            .name
            .to_ascii_lowercase()
            .cmp(&all_objects[b].name.to_ascii_lowercase())
            .then_with(|| {
                all_objects[a]
                    .schema
                    .to_ascii_lowercase()
                    .cmp(&all_objects[b].schema.to_ascii_lowercase())
            })
    });

    let mut nodes: Vec<ErNode> = Vec::new();
    let mut edges: Vec<ErEdge> = Vec::new();
    let mut view_ddls: Vec<(usize, String, String)> = Vec::new();

    // M21: Fetch fallback per-object columns with bounded concurrency (up to 8 in-flight via JoinSet) while preserving deterministic order!
    let mut fetched_cols_by_idx: HashMap<usize, Vec<ColumnItem>> = HashMap::new();
    if preloaded_cols.is_empty() && !matched_indices.is_empty() {
        let mut join_set: tokio::task::JoinSet<(usize, Vec<ColumnItem>)> = tokio::task::JoinSet::new();
        for &idx in &matched_indices {
            if join_set.len() >= MAX_CONCURRENT_METADATA_FETCHES {
                if let Some(Ok((done_idx, cols))) = join_set.join_next().await {
                    fetched_cols_by_idx.insert(done_idx, cols);
                }
            }
            let p = profile.clone();
            let db = database.to_string();
            let sch = all_objects[idx].schema.clone();
            let nm = all_objects[idx].name.clone();
            join_set.spawn(async move {
                let cols = dispatcher::list_columns(&p, &db, &sch, &nm)
                    .await
                    .unwrap_or_default();
                (idx, cols)
            });
        }
        while let Some(res) = join_set.join_next().await {
            if let Ok((done_idx, cols)) = res {
                fetched_cols_by_idx.insert(done_idx, cols);
            }
        }
    }

    for idx in matched_indices {
        let obj = &all_objects[idx];
        let node_id = format!("{}.{}", obj.schema, obj.name);
        let qid_low = node_id.to_ascii_lowercase();
        let cols = if let Some(c) = preloaded_cols.get(&qid_low) {
            c.clone()
        } else if let Some(c) = fetched_cols_by_idx.remove(&idx) {
            c
        } else {
            Vec::new()
        };
        let mut node_ddl = String::new();
        if obj.kind == "VIEW" {
            if let Some(d) = resolved_ddls.get(&idx).or_else(|| {
                lookup_preloaded_view_ddl(
                    &preloaded_view_ddls,
                    &obj.schema,
                    &obj.name,
                    &obj_by_name,
                )
            }) {
                node_ddl = d.clone();
                view_ddls.push((idx, node_id.clone(), d.clone()));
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

    let mut seen_edges: HashSet<String> = HashSet::new();
    for (view_idx, view_id, ddl) in &view_ddls {
        let view_schema = &all_objects[*view_idx].schema;
        for ref_name in extract_referenced_tables_from_sql(ddl) {
            if let Some(src_idx) =
                resolve_sql_ref_idx(&ref_name, view_schema, &obj_by_id, &obj_by_name)
            {
                if src_idx != *view_idx && selected_set.contains(&src_idx) {
                    let src_obj = &all_objects[src_idx];
                    let src_id = format!("{}.{}", src_obj.schema, src_obj.name);
                    let ek = format!("lin:{}->{}", src_id, view_id);
                    if seen_edges.insert(ek) {
                        edges.push(ErEdge {
                            from_id: src_id,
                            to_id: view_id.clone(),
                            kind: "lineage".to_string(),
                            label: "reads".to_string(),
                        });
                    }
                }
            }
        }
    }

    let missing_views = nodes.iter().filter(|n| n.kind == "VIEW" && n.ddl.trim().is_empty()).count();
    Ok(ErGraph {
        database: database.to_string(),
        warnings: er_coverage_warnings(&nodes, all_objects.len(), max_objects, missing_views),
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

    #[tokio::test]
    async fn duckdb_catalog_is_consistent_across_many_views_and_schemas() {
        let path = std::env::temp_dir().join(format!("lineage_{}.duckdb", uuid::Uuid::new_v4()));
        let profile = make_local_profile(EngineKind::Duckdb, &path);
        let mut ddl = String::from(
            "CREATE SCHEMA archive; CREATE SCHEMA sales; CREATE SCHEMA reporting;
             CREATE TABLE archive.orders (id INTEGER NOT NULL, order_value DECIMAL(18,2));
             CREATE TABLE sales.orders (id INTEGER);
             CREATE VIEW sales.vw_sales AS SELECT id FROM sales.orders;",
        );
        for i in 0..16 {
            ddl.push_str(&format!(
                "CREATE VIEW reporting.orders_{i} AS SELECT id, order_value FROM archive.orders;"
            ));
        }
        ddl.push_str("CREATE VIEW reporting.total AS SELECT sum(order_value) AS total FROM reporting.orders_0;");
        dispatcher::execute_query(&profile, None, &ddl, 100, false, false)
            .await
            .unwrap();

        let db = dispatcher::list_databases(&profile)
            .await
            .unwrap()
            .remove(0);
        let catalog = load_er_catalog(&profile, &db).await.unwrap();
        assert_eq!(catalog.objects.len(), 20);
        assert_eq!(catalog.views.len(), 18);
        assert_eq!(catalog.columns["sales.orders"].len(), 1);
        assert!(!catalog.columns["archive.orders"][0].nullable);
        assert!(load_er_catalog(&profile, "other'db")
            .await
            .unwrap()
            .objects
            .is_empty());
        for database in ["", &db] {
            let graph =
                build_er_lineage_scoped(&profile, database, 0, Some("archive.orders"), None)
                    .await
                    .unwrap();
            assert_eq!(graph.nodes.len(), 18);
            assert_eq!(
                graph.edges.iter().filter(|e| e.kind == "lineage").count(),
                17
            );
            assert!(graph.nodes.iter().all(|n| n.schema != "sales"));
            for node in &graph.nodes {
                let names: Vec<_> = node.columns.iter().map(|c| c.name.as_str()).collect();
                if node.id == "reporting.total" {
                    assert_eq!(names, ["total"]);
                } else {
                    assert_eq!(names, ["id", "order_value"]);
                }
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn er_lineage_traces_deep_downstream_capped_cycles_and_schema_accurate_refs() {
        // 1. Direct schema-resolution unit checks (explicit, same-schema bare, unique bare, ambiguous bare)
        let mut obj_by_id: HashMap<String, usize> = HashMap::new();
        obj_by_id.insert("sales.orders".into(), 0);
        obj_by_id.insert("archive.orders".into(), 1);
        obj_by_id.insert("sales.customers".into(), 2);
        let mut obj_by_name: HashMap<String, Vec<usize>> = HashMap::new();
        obj_by_name.insert("orders".into(), vec![0, 1]);
        obj_by_name.insert("customers".into(), vec![2]);

        // Explicit schema requires exact match (never falls back to another schema)
        assert_eq!(resolve_sql_ref_idx("sales.orders", "reporting", &obj_by_id, &obj_by_name), Some(0));
        assert_eq!(resolve_sql_ref_idx("archive.orders", "sales", &obj_by_id, &obj_by_name), Some(1));
        assert_eq!(resolve_sql_ref_idx("dbo.orders", "sales", &obj_by_id, &obj_by_name), None);
        assert_eq!(resolve_sql_ref_idx("staging.customers", "sales", &obj_by_id, &obj_by_name), None);
        // Bare name prefers referencing view's schema first
        assert_eq!(resolve_sql_ref_idx("orders", "sales", &obj_by_id, &obj_by_name), Some(0));
        assert_eq!(resolve_sql_ref_idx("orders", "archive", &obj_by_id, &obj_by_name), Some(1));
        // Bare name in another schema resolves ONLY when unique, never arbitrarily when ambiguous
        assert_eq!(resolve_sql_ref_idx("customers", "reporting", &obj_by_id, &obj_by_name), Some(2));
        assert_eq!(resolve_sql_ref_idx("orders", "reporting", &obj_by_id, &obj_by_name), None);

        // 2. Temp SQLite: T304 -> view0 -> view1 -> ... -> view11 (13 nodes, 12 edges), capped & cyclic
        let sq_path = std::env::temp_dir().join(format!("p_er_deep_{}.sqlite", uuid::Uuid::new_v4()));
        let sq = make_local_profile(EngineKind::Sqlite, &sq_path);

        let mut ddl = String::from(
            "CREATE TABLE T304 (id INTEGER PRIMARY KEY); \
             CREATE VIEW view0 AS SELECT id FROM T304; ",
        );
        for i in 1..=11 {
            ddl.push_str(&format!(
                "CREATE VIEW view{} AS SELECT id FROM view{}; ",
                i,
                i - 1
            ));
        }
        // Cyclic views (must not hang BFS)
        ddl.push_str(
            "CREATE VIEW cyc_a AS SELECT id FROM cyc_b; \
             CREATE VIEW cyc_b AS SELECT id FROM cyc_a;",
        );
        dispatcher::execute_query(&sq, Some("main"), &ddl, 100, false, false)
            .await
            .unwrap();

        // Full upstream from leaf view11 (max_objects = 0)
        let up_full = build_er_lineage_scoped(&sq, "main", 0, Some("main.view11"), None)
            .await
            .unwrap();
        assert_eq!(up_full.nodes.len(), 13, "Expected all 13 upstream nodes, got: {:?}", up_full.nodes.iter().map(|n| &n.id).collect::<Vec<_>>());
        assert_eq!(up_full.edges.iter().filter(|e| e.kind == "lineage").count(), 12);

        // Full transitive downstream from root table T304 (max_objects = 0)
        let down_full = build_er_lineage_scoped(&sq, "main", 0, Some("main.T304"), None)
            .await
            .unwrap();
        assert_eq!(
            down_full.nodes.len(),
            13,
            "Expected all 13 transitive downstream nodes from main.T304, got: {:?}",
            down_full.nodes.iter().map(|n| &n.id).collect::<Vec<_>>()
        );
        assert_eq!(
            down_full.edges.iter().filter(|e| e.kind == "lineage").count(),
            12
        );
        assert!(down_full.nodes.iter().any(|n| n.id == "main.view11"));

        // Exact budget when capped (max_objects = 5 -> T304 + view0..=view3, 4 edges)
        let down_capped = build_er_lineage_scoped(&sq, "main", 5, Some("main.T304"), None)
            .await
            .unwrap();
        assert_eq!(down_capped.nodes.len(), 5);
        assert_eq!(down_capped.edges.iter().filter(|e| e.kind == "lineage").count(), 4);
        assert!(down_capped.nodes.iter().any(|n| n.id == "main.view3"));
        assert!(!down_capped.nodes.iter().any(|n| n.id == "main.view4"));

        // Exact budget = 1
        let down_one = build_er_lineage_scoped(&sq, "main", 1, Some("main.T304"), None)
            .await
            .unwrap();
        assert_eq!(down_one.nodes.len(), 1);
        assert_eq!(down_one.edges.len(), 0);

        // Cycle terminates cleanly with max_objects = 0 and keeps cycle edges
        let cyc = build_er_lineage_scoped(&sq, "main", 0, Some("main.cyc_a"), None)
            .await
            .unwrap();
        assert_eq!(cyc.nodes.len(), 2);
        assert!(cyc.edges.iter().any(|e| e.from_id == "main.cyc_b" && e.to_id == "main.cyc_a"));
        assert!(cyc.edges.iter().any(|e| e.from_id == "main.cyc_a" && e.to_id == "main.cyc_b"));

        // 3. Multi-schema DuckDB: same-schema preference, explicit schema (incl. missing), unique bare, and ambiguous bare
        let duck_path = std::env::temp_dir().join(format!("p_er_schemas_{}.duckdb", uuid::Uuid::new_v4()));
        let duck = make_local_profile(EngineKind::Duckdb, &duck_path);
        dispatcher::execute_query(
            &duck,
            None,
            "CREATE SCHEMA sales; \
             CREATE SCHEMA archive; \
             CREATE SCHEMA reporting; \
             CREATE SCHEMA ghost; \
             CREATE TABLE main.orders (id INTEGER); \
             CREATE TABLE sales.orders (id INTEGER); \
             CREATE TABLE archive.orders (id INTEGER); \
             CREATE TABLE ghost.orders (id INTEGER); \
             CREATE TABLE main.unique_src (id INTEGER); \
             CREATE VIEW reporting.vw_explicit_archive AS SELECT id FROM archive.orders; \
             CREATE VIEW reporting.vw_ambig_bare AS SELECT id FROM orders; \
             CREATE VIEW reporting.vw_unique_bare AS SELECT id FROM unique_src; \
             CREATE VIEW reporting.vw_missing_schema AS SELECT id FROM ghost.orders; \
             DROP TABLE ghost.orders; \
             DROP SCHEMA ghost; \
             SET schema = 'sales'; \
             CREATE VIEW vw_sales_bare AS SELECT id FROM orders;",
            100,
            false,
            false,
        )
        .await
        .unwrap();

        // Focusing archive.orders must link ONLY reporting.vw_explicit_archive (NEVER sales.vw_sales_bare, reporting.vw_ambig_bare, or vw_missing_schema!)
        let arch_graph = build_er_lineage_scoped(&duck, "", 0, Some("archive.orders"), None)
            .await
            .unwrap();
        assert!(arch_graph.nodes.iter().any(|n| n.id == "reporting.vw_explicit_archive"));
        assert!(
            !arch_graph.nodes.iter().any(|n| n.id == "sales.vw_sales_bare"),
            "archive.orders must NOT pull in sales.vw_sales_bare: {:?}",
            arch_graph.nodes.iter().map(|n| &n.id).collect::<Vec<_>>()
        );
        assert!(
            !arch_graph.nodes.iter().any(|n| n.id == "reporting.vw_ambig_bare"),
            "Ambiguous bare `orders` in reporting.vw_ambig_bare must NOT bind to archive.orders"
        );
        assert!(
            !arch_graph.nodes.iter().any(|n| n.id == "reporting.vw_missing_schema"),
            "Explicit missing ghost.orders must NOT bind to archive.orders"
        );

        // Focusing reporting.vw_ambig_bare must NOT arbitrarily pull in main.orders, sales.orders, or archive.orders
        let ambig_graph = build_er_lineage_scoped(&duck, "", 0, Some("reporting.vw_ambig_bare"), None)
            .await
            .unwrap();
        assert_eq!(ambig_graph.nodes.len(), 1);
        assert!(ambig_graph.edges.is_empty());

        // Unique bare ref in another schema resolves to main.unique_src
        let uniq_graph = build_er_lineage_scoped(&duck, "", 0, Some("reporting.vw_unique_bare"), None)
            .await
            .unwrap();
        assert!(uniq_graph.edges.iter().any(|e| e.from_id == "main.unique_src" && e.to_id == "reporting.vw_unique_bare"));

        // Explicit missing schema in reporting.vw_missing_schema must NOT fall back to any other schema's orders
        let miss_graph = build_er_lineage_scoped(&duck, "", 0, Some("reporting.vw_missing_schema"), None)
            .await
            .unwrap();
        assert_eq!(miss_graph.nodes.len(), 1);
        assert!(miss_graph.edges.is_empty());

        // Same-schema bare reference in sales.vw_sales_bare prefers sales.orders (in both builders!)
        let sales_graph = build_er_lineage_scoped(&duck, "", 0, Some("sales.vw_sales_bare"), None)
            .await
            .unwrap();
        assert!(sales_graph.edges.iter().any(|e| e.from_id == "sales.orders" && e.to_id == "sales.vw_sales_bare"));
        assert!(!sales_graph.edges.iter().any(|e| e.from_id == "archive.orders"));
        assert!(!sales_graph.edges.iter().any(|e| e.from_id == "main.orders"));

        let mut stems = HashSet::new();
        stems.insert("vw_sales_bare".to_string());
        stems.insert("vw_ambig_bare".to_string());
        stems.insert("vw_explicit_archive".to_string());
        stems.insert("vw_unique_bare".to_string());
        stems.insert("vw_missing_schema".to_string());
        let target_graph = build_er_lineage_for_targets(&duck, "", &stems, 0)
            .await
            .unwrap();
        assert!(target_graph.edges.iter().any(|e| e.from_id == "sales.orders" && e.to_id == "sales.vw_sales_bare"));
        assert!(target_graph.edges.iter().any(|e| e.from_id == "archive.orders" && e.to_id == "reporting.vw_explicit_archive"));
        assert!(target_graph.edges.iter().any(|e| e.from_id == "main.unique_src" && e.to_id == "reporting.vw_unique_bare"));
        assert!(
            !target_graph.edges.iter().any(|e| e.to_id == "reporting.vw_ambig_bare"),
            "build_er_lineage_for_targets must NOT bind ambiguous bare `orders` in reporting.vw_ambig_bare: {:?}",
            target_graph.edges
        );
        assert!(
            !target_graph.edges.iter().any(|e| e.to_id == "reporting.vw_missing_schema"),
            "build_er_lineage_for_targets must NOT bind missing explicit ghost.orders: {:?}",
            target_graph.edges
        );

        let _ = std::fs::remove_file(&sq_path);
        let _ = std::fs::remove_file(&duck_path);
    }
}
