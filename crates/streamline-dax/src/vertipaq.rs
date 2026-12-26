//! Pure-Rust VertiPaq Analyzer & `.vpax` exporter.
//!
//! Designed to solve DaxStudio#220 / #1362 / #845:
//! - Fast **DMV-only** default (<2 seconds, zero DAX scans against fact tables, never crashes Tabular!)
//! - Optional opt-in batched data statistics (`read_stats_from_data: true`) with bounded batch sizes
//! - Automated best-practice diagnostics (high-cardinality float/datetime, auto-date bloat,
//!   bi-directional relationships, `IsAvailableInMDX` optimization hints, calculated column bloat)
//! - Standard `.vpax` ZIP export (`DaxVpaView.json` + `DaxModel.json`) compatible with DAX Studio / Bravo

use crate::dmv::{self, get_str};
use crate::models::{
    ModelSchema, VertiPaqColumnMetric, VertiPaqDiagnostic, VertiPaqOptions,
    VertiPaqRelationshipMetric, VertiPaqReport, VertiPaqSummary, VertiPaqTableMetric,
};
use crate::xml_parse::result_set_to_maps;
use crate::xmla_http::XmlaHttpClient;
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::Instant;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

/// Collect full VertiPaq Analyzer metrics for the active catalog on `client`.
pub async fn collect_vertipaq_report(
    client: &mut XmlaHttpClient,
    options: &VertiPaqOptions,
) -> Result<VertiPaqReport, String> {
    let started = Instant::now();
    let schema = dmv::load_model_schema(client).await?;

    let mut storage_dmv_errors: Vec<String> = Vec::new();
    let storage_tables = match query_dmv(client, "SELECT * FROM $SYSTEM.DISCOVER_STORAGE_TABLES").await {
        Ok(rows) => rows,
        Err(e) => {
            storage_dmv_errors.push(format!("DISCOVER_STORAGE_TABLES: {}", e));
            Vec::new()
        }
    };
    let storage_cols = match query_dmv(
        client,
        "SELECT * FROM $SYSTEM.DISCOVER_STORAGE_TABLE_COLUMNS",
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            storage_dmv_errors.push(format!("DISCOVER_STORAGE_TABLE_COLUMNS: {}", e));
            Vec::new()
        }
    };
    let storage_segments = match query_dmv(
        client,
        "SELECT * FROM $SYSTEM.DISCOVER_STORAGE_TABLE_COLUMN_SEGMENTS",
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            storage_dmv_errors.push(format!("DISCOVER_STORAGE_TABLE_COLUMN_SEGMENTS: {}", e));
            Vec::new()
        }
    };

    let mut report = build_vertipaq_report(
        &schema,
        &storage_tables,
        &storage_cols,
        &storage_segments,
        !options.read_stats_from_data,
        started.elapsed().as_millis() as u64,
    );

    // M12: Mark storage metrics incomplete if any storage DMV failed OR returned empty while model has tables
    let storage_missing = !storage_dmv_errors.is_empty()
        || (!report.tables.is_empty() && storage_tables.is_empty() && storage_segments.is_empty());
    if storage_missing {
        report.summary.storage_metrics_complete = false;
        let detail = if !storage_dmv_errors.is_empty() {
            format!(
                "{} storage DMV query(ies) failed ({})",
                storage_dmv_errors.len(),
                storage_dmv_errors.join("; ")
            )
        } else {
            "DISCOVER_STORAGE_* DMVs returned empty rowsets for a non-empty model".to_string()
        };
        report.diagnostics.push(VertiPaqDiagnostic {
            severity: "warning".to_string(),
            category: "Storage DMV".to_string(),
            object: schema.database_name.clone(),
            message: format!(
                "Incomplete VertiPaq storage metrics: {}. Reported memory sizes may be partial or 0 bytes and should not be treated as memory reductions.",
                detail
            ),
            recommendation: "Verify XMLA/Workspace Admin permissions for $SYSTEM.DISCOVER_STORAGE_* DMVs and re-run VertiPaq Analyzer.".to_string(),
        });
    }

    // M11: Batch relationship RI checks (up to 10 per DAX ROW query with single-rel fallback) and
    // track checked / skipped / failed separately so a failed check never looks like missing_keys == 0!
    if options.read_stats_from_data && !report.relationships.is_empty() {
        let batch_cap = options.stats_column_batch_size.clamp(1, 10);
        let mut checked = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        for batch in report.relationships.chunks_mut(batch_cap) {
            let mut valid_indices: Vec<usize> = Vec::new();
            for (idx, rel) in batch.iter_mut().enumerate() {
                if rel.from_table.is_empty()
                    || rel.from_column.is_empty()
                    || rel.to_table.is_empty()
                    || rel.to_column.is_empty()
                {
                    rel.ri_check_status = "skipped".to_string();
                    skipped += 1;
                } else {
                    valid_indices.push(idx);
                }
            }
            if valid_indices.is_empty() {
                continue;
            }
            let row_pairs: Vec<String> = valid_indices
                .iter()
                .map(|&idx| {
                    let rel = &batch[idx];
                    format!(
                        "\"r{}\", COUNTROWS(EXCEPT(VALUES('{}'[{}]), VALUES('{}'[{}])))",
                        idx,
                        rel.from_table.replace('\'', "''"),
                        rel.from_column.replace(']', "]]"),
                        rel.to_table.replace('\'', "''"),
                        rel.to_column.replace(']', "]]")
                    )
                })
                .collect();
            let batch_dax = format!("EVALUATE ROW({})", row_pairs.join(", "));
            let mut batch_ok = false;
            if let Ok(sets) = client.execute_statement(&batch_dax, 1).await {
                if let Some(row) = sets.first().and_then(|rs| rs.rows.first()) {
                    if row.len() == valid_indices.len() {
                        batch_ok = true;
                        for (col_pos, &idx) in valid_indices.iter().enumerate() {
                            let parsed = row
                                .get(col_pos)
                                .and_then(|c| c.as_deref())
                                .and_then(|s| s.trim().parse::<u64>().ok());
                            if let Some(val) = parsed {
                                batch[idx].missing_keys = val;
                                batch[idx].ri_check_status = "checked".to_string();
                                checked += 1;
                                if let Some(tbl) = report
                                    .tables
                                    .iter_mut()
                                    .find(|t| t.table_name.eq_ignore_ascii_case(&batch[idx].from_table))
                                {
                                    tbl.ri_violations = tbl.ri_violations.saturating_add(val);
                                }
                            } else {
                                batch[idx].ri_check_status = "failed".to_string();
                                failed += 1;
                            }
                        }
                    }
                }
            }
            // Fallback per-relationship when a batched DAX query fails (isolates which relationship failed!)
            if !batch_ok {
                for &idx in &valid_indices {
                    let rel = &mut batch[idx];
                    let dax = format!(
                        "EVALUATE ROW(\"Missing\", COUNTROWS(EXCEPT(VALUES('{}'[{}]), VALUES('{}'[{}]))))",
                        rel.from_table.replace('\'', "''"),
                        rel.from_column.replace(']', "]]"),
                        rel.to_table.replace('\'', "''"),
                        rel.to_column.replace(']', "]]")
                    );
                    let parsed = client
                        .execute_statement(&dax, 1)
                        .await
                        .ok()
                        .and_then(|sets| {
                            sets.first()
                                .and_then(|rs| rs.rows.first())
                                .and_then(|r| r.first())
                                .and_then(|c| c.as_deref())
                                .and_then(|s| s.trim().parse::<u64>().ok())
                        });
                    if let Some(val) = parsed {
                        rel.missing_keys = val;
                        rel.ri_check_status = "checked".to_string();
                        checked += 1;
                        if let Some(tbl) = report
                            .tables
                            .iter_mut()
                            .find(|t| t.table_name.eq_ignore_ascii_case(&rel.from_table))
                        {
                            tbl.ri_violations = tbl.ri_violations.saturating_add(val);
                        }
                    } else {
                        rel.ri_check_status = "failed".to_string();
                        failed += 1;
                    }
                }
            }
        }
        report.summary.ri_checked_count = checked;
        report.summary.ri_skipped_count = skipped;
        report.summary.ri_failed_count = failed;
        if failed > 0 || skipped > 0 {
            report.diagnostics.push(VertiPaqDiagnostic {
                severity: "medium".to_string(),
                category: "RI Coverage".to_string(),
                object: schema.database_name.clone(),
                message: format!(
                    "Incomplete referential integrity check coverage: {} checked, {} skipped, {} failed out of {} relationship(s).",
                    checked,
                    skipped,
                    failed,
                    report.relationships.len()
                ),
                recommendation: "Failed relationships have ri_check_status='failed' (do not treat missing_keys=0 as clean); verify column names and XMLA query permissions.".to_string(),
            });
        }
    } else if !report.relationships.is_empty() {
        report.summary.ri_skipped_count = report.relationships.len();
        for rel in &mut report.relationships {
            rel.ri_check_status = "skipped".to_string();
        }
    }

    Ok(report)
}

async fn query_dmv(
    client: &mut XmlaHttpClient,
    dmv_sql: &str,
) -> Result<Vec<HashMap<String, String>>, String> {
    let sets = client.execute_statement(dmv_sql, 200_000).await?;
    Ok(sets.first().map(result_set_to_maps).unwrap_or_default())
}

/// Pure, deterministic aggregation of `TMSCHEMA_*` + `DISCOVER_STORAGE_*` DMVs into a `VertiPaqReport`.
/// Separated from network I/O so it can be thoroughly unit-tested offline.
pub fn build_vertipaq_report(
    schema: &ModelSchema,
    storage_tables: &[HashMap<String, String>],
    storage_cols: &[HashMap<String, String>],
    storage_segments: &[HashMap<String, String>],
    dmv_only: bool,
    collection_ms: u64,
) -> VertiPaqReport {
    // 1. Extract table row counts & relationship sizes from DISCOVER_STORAGE_TABLES
    let mut table_rows: HashMap<String, u64> = HashMap::new();
    let mut rel_sizes: HashMap<String, u64> = HashMap::new(); // table_name -> total relationship index bytes

    for row in storage_tables {
        let dim = get_str(row, "DIMENSION_NAME");
        let tbl_id = get_str(row, "TABLE_ID");
        let rows_count = parse_u64(row, "ROWS_COUNT");
        if dim.is_empty() {
            continue;
        }
        // Main data table starts with the table name (not H$ hierarchy or R$ relationship)
        if !tbl_id.starts_with("H$") && !tbl_id.starts_with("R$") && !tbl_id.starts_with("U$") {
            let entry = table_rows.entry(dim.to_ascii_lowercase()).or_insert(0);
            *entry = (*entry).max(rows_count);
        }
    }

    // 2. Extract dictionary size, encoding, hierarchy size & cardinality from DISCOVER_STORAGE_TABLE_COLUMNS
    // Key: (table_lower, column_lower)
    #[derive(Default)]
    struct ColAccum {
        cardinality: u64,
        dictionary_bytes: u64,
        hierarchy_bytes: u64,
        data_bytes: u64,
        segments: u64,
        encoding: String,
    }
    let mut col_stats: HashMap<(String, String), ColAccum> = HashMap::new();

    for row in storage_cols {
        let dim = get_str(row, "DIMENSION_NAME");
        let col_type = get_str(row, "COLUMN_TYPE").to_ascii_uppercase();
        let attr = get_str(row, "ATTRIBUTE_NAME");
        let dict_bytes = parse_u64(row, "DICTIONARY_SIZE");
        let cardinality = parse_u64(row, "DICTIONARY_ISPAGEABLE")
            .max(parse_u64(row, "ATTRIBUTE_HIERARCHY_SIZE")); // fallback handled below

        // Actual cardinality lives in `DICTIONARY_SIZE` / `ROWS_COUNT` or `COLUMN_CARDINALITY`
        let real_card = parse_u64(row, "COLUMN_CARDINALITY")
            .max(parse_u64(row, "DICTIONARY_COUNT"));
        let _ = cardinality;

        if dim.is_empty() || attr.is_empty() {
            continue;
        }
        let key = (dim.to_ascii_lowercase(), attr.to_ascii_lowercase());
        let acc = col_stats.entry(key).or_default();

        match col_type.as_str() {
            "BASIC_DATA" => {
                acc.dictionary_bytes = acc.dictionary_bytes.saturating_add(dict_bytes);
                let enc = get_str(row, "COLUMN_ENCODING");
                if !enc.is_empty() {
                    acc.encoding = map_encoding(&enc);
                }
                if real_card > 0 {
                    acc.cardinality = acc.cardinality.max(real_card);
                }
            }
            "USER_HIERARCHY" | "ATTRIBUTE_HIERARCHY" | "RELATIONSHIP" => {
                let sz = parse_u64(row, "USED_SIZE").max(dict_bytes);
                if col_type == "RELATIONSHIP" {
                    let e = rel_sizes.entry(dim.to_ascii_lowercase()).or_insert(0);
                    *e = e.saturating_add(sz);
                } else {
                    acc.hierarchy_bytes = acc.hierarchy_bytes.saturating_add(sz);
                }
            }
            _ => {
                acc.dictionary_bytes = acc.dictionary_bytes.saturating_add(dict_bytes);
            }
        }
    }

    // 3. Extract compressed column data bytes, hierarchy bytes & segment count from DISCOVER_STORAGE_TABLE_COLUMN_SEGMENTS
    for row in storage_segments {
        let dim = get_str(row, "DIMENSION_NAME");
        let table_id = get_str(row, "TABLE_ID");
        let col_id = get_str(row, "COLUMN_ID");
        let used_size = parse_u64(row, "USED_SIZE");

        if dim.is_empty() {
            continue;
        }

        if table_id.starts_with("R$") {
            let e = rel_sizes.entry(dim.to_ascii_lowercase()).or_insert(0);
            *e = e.saturating_add(used_size);
            continue;
        }

        if table_id.starts_with("H$") || table_id.starts_with("U$") {
            // In Analysis Services H$ segments, COLUMN_ID is POS_TO_ID / ID_TO_POS — extract real column from TABLE_ID!
            if let Some(col_from_tbl) = extract_hierarchy_column_name(&table_id, &dim) {
                let key = (dim.to_ascii_lowercase(), col_from_tbl.to_ascii_lowercase());
                let acc = col_stats.entry(key).or_default();
                acc.hierarchy_bytes = acc.hierarchy_bytes.saturating_add(used_size);
            }
            continue;
        }

        let attr_name = extract_column_name_from_segment(&col_id);
        if attr_name.is_empty() {
            continue;
        }

        let key = (dim.to_ascii_lowercase(), attr_name.to_ascii_lowercase());
        let acc = col_stats.entry(key).or_default();
        acc.data_bytes = acc.data_bytes.saturating_add(used_size);
        acc.segments = acc.segments.saturating_add(1);
    }

    // Also pull hierarchy row counts from DISCOVER_STORAGE_TABLES (`H$<Table>$<Column> (<id>)`) as exact column cardinality!
    for row in storage_tables {
        let dim = get_str(row, "DIMENSION_NAME");
        let tbl_id = get_str(row, "TABLE_ID");
        let rows_count = parse_u64(row, "ROWS_COUNT");
        if tbl_id.starts_with("H$") {
            if let Some(col_clean) = extract_hierarchy_column_name(&tbl_id, &dim) {
                if !dim.is_empty() && !col_clean.is_empty() {
                    let key = (dim.to_ascii_lowercase(), col_clean.to_ascii_lowercase());
                    let acc = col_stats.entry(key).or_default();
                    acc.cardinality = acc.cardinality.max(rows_count);
                }
            }
        }
    }

    // 4. Assemble Column Metrics
    let mut columns: Vec<VertiPaqColumnMetric> = Vec::with_capacity(schema.columns.len());
    let mut table_totals: HashMap<String, (u64, u64, u64, usize)> = HashMap::new(); // (data, dict, hier, col_count)

    for c in &schema.columns {
        let key = (
            c.table_name.to_ascii_lowercase(),
            c.name.to_ascii_lowercase(),
        );
        let acc = col_stats.get(&key);
        let data_sz = acc.map(|a| a.data_bytes).unwrap_or(0);
        let dict_sz = acc.map(|a| a.dictionary_bytes).unwrap_or(0);
        let hier_sz = acc.map(|a| a.hierarchy_bytes).unwrap_or(0);
        let total_sz = data_sz.saturating_add(dict_sz).saturating_add(hier_sz);
        let card = acc.map(|a| a.cardinality).unwrap_or(0);
        let segs = acc.map(|a| a.segments).unwrap_or(0);
        let enc = acc
            .map(|a| a.encoding.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("UNKNOWN")
            .to_string();

        let tentry = table_totals
            .entry(c.table_name.to_ascii_lowercase())
            .or_insert((0, 0, 0, 0));
        tentry.0 = tentry.0.saturating_add(data_sz);
        tentry.1 = tentry.1.saturating_add(dict_sz);
        tentry.2 = tentry.2.saturating_add(hier_sz);
        tentry.3 += 1;

        columns.push(VertiPaqColumnMetric {
            table_name: c.table_name.clone(),
            column_name: c.name.clone(),
            data_type: c.data_type.clone(),
            encoding: enc,
            cardinality: card,
            data_size_bytes: data_sz,
            dictionary_size_bytes: dict_sz,
            hierarchy_size_bytes: hier_sz,
            total_size_bytes: total_sz,
            pct_of_table: 0.0,
            pct_of_model: 0.0,
            segments_count: segs,
            is_available_in_mdx: c.is_available_in_mdx,
            is_hidden: c.is_hidden,
            column_type: c.column_type.clone(),
        });
    }

    // 5. Assemble Table Metrics
    let mut part_counts: HashMap<String, usize> = HashMap::new();
    for p in &schema.partitions {
        *part_counts.entry(p.table_name.to_ascii_lowercase()).or_insert(0) += 1;
    }

    let mut tables: Vec<VertiPaqTableMetric> = Vec::with_capacity(schema.tables.len());
    let mut total_model_bytes: u64 = 0;
    let mut max_table_rows: u64 = 0;

    for t in &schema.tables {
        let tkey = t.name.to_ascii_lowercase();
        let (data_sz, dict_sz, hier_sz, col_cnt) =
            table_totals.get(&tkey).copied().unwrap_or((0, 0, 0, 0));
        let rel_sz = rel_sizes.get(&tkey).copied().unwrap_or(0);
        let total_sz = data_sz
            .saturating_add(dict_sz)
            .saturating_add(hier_sz)
            .saturating_add(rel_sz);
        let rcnt = table_rows.get(&tkey).copied().unwrap_or(0);
        max_table_rows = max_table_rows.max(rcnt);
        total_model_bytes = total_model_bytes.saturating_add(total_sz);

        tables.push(VertiPaqTableMetric {
            table_name: t.name.clone(),
            row_count: rcnt,
            columns_count: col_cnt,
            partitions_count: part_counts.get(&tkey).copied().unwrap_or(1),
            data_size_bytes: data_sz,
            dictionary_size_bytes: dict_sz,
            hierarchy_size_bytes: hier_sz,
            relationships_size_bytes: rel_sz,
            total_size_bytes: total_sz,
            pct_of_model: 0.0,
            ri_violations: 0,
        });
    }

    // Backfill % of table and % of model
    let table_total_lookup: HashMap<String, u64> = tables
        .iter()
        .map(|t| (t.table_name.to_ascii_lowercase(), t.total_size_bytes))
        .collect();

    for t in &mut tables {
        if total_model_bytes > 0 {
            t.pct_of_model = round2((t.total_size_bytes as f64 / total_model_bytes as f64) * 100.0);
        }
    }
    for c in &mut columns {
        let t_total = table_total_lookup
            .get(&c.table_name.to_ascii_lowercase())
            .copied()
            .unwrap_or(0);
        if t_total > 0 {
            c.pct_of_table = round2((c.total_size_bytes as f64 / t_total as f64) * 100.0);
        }
        if total_model_bytes > 0 {
            c.pct_of_model = round2((c.total_size_bytes as f64 / total_model_bytes as f64) * 100.0);
        }
    }

    // Sort biggest first (size -> row count -> column count so REST mode still surfaces fact tables first!)
    tables.sort_by_key(|a| {
        (
            std::cmp::Reverse(a.total_size_bytes),
            std::cmp::Reverse(a.row_count),
            std::cmp::Reverse(a.columns_count),
        )
    });
    columns.sort_by_key(|a| {
        (
            std::cmp::Reverse(a.total_size_bytes),
            std::cmp::Reverse(a.cardinality),
        )
    });

    // 6. Relationship Metrics
    let col_card_lookup: HashMap<(String, String), u64> = columns
        .iter()
        .map(|c| {
            (
                (
                    c.table_name.to_ascii_lowercase(),
                    c.column_name.to_ascii_lowercase(),
                ),
                c.cardinality,
            )
        })
        .collect();

    let relationships: Vec<VertiPaqRelationshipMetric> = schema
        .relationships
        .iter()
        .map(|r| {
            let from_card = col_card_lookup
                .get(&(
                    r.from_table.to_ascii_lowercase(),
                    r.from_column.to_ascii_lowercase(),
                ))
                .copied()
                .unwrap_or(0);
            let to_card = col_card_lookup
                .get(&(
                    r.to_table.to_ascii_lowercase(),
                    r.to_column.to_ascii_lowercase(),
                ))
                .copied()
                .unwrap_or(0);
            VertiPaqRelationshipMetric {
                name: r.name.clone(),
                from_table: r.from_table.clone(),
                from_column: r.from_column.clone(),
                to_table: r.to_table.clone(),
                to_column: r.to_column.clone(),
                is_active: r.is_active,
                cross_filtering: r.cross_filtering.clone(),
                from_cardinality: from_card,
                to_cardinality: to_card,
                used_size_bytes: 0,
                missing_keys: 0,
                invalid_rows: 0,
                ri_check_status: "unchecked".to_string(),
            }
        })
        .collect();

    // 7. Automated Best-Practice Diagnostics
    let diagnostics = generate_diagnostics(&tables, &columns, &relationships);
    let storage_complete = tables.is_empty() || !storage_tables.is_empty() || !storage_segments.is_empty();

    VertiPaqReport {
        summary: VertiPaqSummary {
            model_name: schema.database_name.clone(),
            collected_at_utc: chrono::Utc::now().to_rfc3339(),
            total_size_bytes: total_model_bytes,
            table_count: tables.len(),
            column_count: columns.len(),
            measure_count: schema.measures.len(),
            relationship_count: relationships.len(),
            max_table_rows,
            dmv_only,
            collection_ms,
            storage_metrics_complete: storage_complete,
            ri_checked_count: 0,
            ri_skipped_count: 0,
            ri_failed_count: 0,
        },
        tables,
        columns,
        relationships,
        diagnostics,
        measures: schema.measures.clone(),
    }
}

fn generate_diagnostics(
    tables: &[VertiPaqTableMetric],
    columns: &[VertiPaqColumnMetric],
    relationships: &[VertiPaqRelationshipMetric],
) -> Vec<VertiPaqDiagnostic> {
    let mut diags = Vec::new();

    // Auto Date/Time hidden tables (`LocalDateTable_*`)
    let auto_date_tables: Vec<&VertiPaqTableMetric> = tables
        .iter()
        .filter(|t| t.table_name.starts_with("LocalDateTable_") || t.table_name.starts_with("DateTableTemplate_"))
        .collect();
    if !auto_date_tables.is_empty() {
        let bloat_bytes: u64 = auto_date_tables
            .iter()
            .map(|t| t.total_size_bytes)
            .fold(0u64, u64::saturating_add);
        diags.push(VertiPaqDiagnostic {
            severity: "high".to_string(),
            category: "AutoDateTime".to_string(),
            object: format!("{} hidden LocalDateTable tables", auto_date_tables.len()),
            message: format!(
                "Power BI Auto Date/Time generated {} hidden date tables consuming {:.2} MB.",
                auto_date_tables.len(),
                bloat_bytes as f64 / (1024.0 * 1024.0)
            ),
            recommendation: "Disable Auto Date/Time and use a single shared Date dimension table."
                .to_string(),
        });
    }

    // High-cardinality columns & IsAvailableInMDX on hidden/key columns
    for c in columns.iter().take(50) {
        if c.pct_of_model >= 15.0 && c.total_size_bytes >= 5 * 1024 * 1024 {
            diags.push(VertiPaqDiagnostic {
                severity: "high".to_string(),
                category: "ColumnSize".to_string(),
                object: format!("'{}'[{}]", c.table_name, c.column_name),
                message: format!(
                    "Single column accounts for {:.1}% of total model memory ({:.2} MB, cardinality {}).",
                    c.pct_of_model,
                    c.total_size_bytes as f64 / (1024.0 * 1024.0),
                    c.cardinality
                ),
                recommendation: if c.data_type == "datetime" {
                    "Split Date and Time into separate columns or round timestamp precision."
                        .to_string()
                } else if c.data_type == "double" {
                    "Convert floating-point values to Fixed Decimal (Currency) or reduce decimal precision."
                        .to_string()
                } else {
                    "Remove column if unused in visuals/measures, or reduce cardinality / disable IsAvailableInMDX."
                        .to_string()
                },
            });
        }
        if c.is_available_in_mdx && c.hierarchy_size_bytes >= 2 * 1024 * 1024 && c.is_hidden {
            diags.push(VertiPaqDiagnostic {
                severity: "medium".to_string(),
                category: "IsAvailableInMDX".to_string(),
                object: format!("'{}'[{}]", c.table_name, c.column_name),
                message: format!(
                    "Hidden column has IsAvailableInMDX=true with {:.2} MB of attribute hierarchy memory.",
                    c.hierarchy_size_bytes as f64 / (1024.0 * 1024.0)
                ),
                recommendation: "Set IsAvailableInMDX = false on hidden key/numeric columns to eliminate attribute hierarchy overhead."
                    .to_string(),
            });
        }
    }

    // Bidirectional relationships
    let mut seen_bidir: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    for r in relationships {
        if r.cross_filtering.eq_ignore_ascii_case("BothDirections") {
            let a = format!("{}.{}", r.from_table.to_ascii_lowercase(), r.from_column.to_ascii_lowercase());
            let b = format!("{}.{}", r.to_table.to_ascii_lowercase(), r.to_column.to_ascii_lowercase());
            let pair = if a <= b { (a, b) } else { (b, a) };
            if !seen_bidir.insert(pair) {
                continue;
            }
            diags.push(VertiPaqDiagnostic {
                severity: "medium".to_string(),
                category: "Relationship".to_string(),
                object: format!("'{}'[{}] <-> '{}'[{}]", r.from_table, r.from_column, r.to_table, r.to_column),
                message: "Bidirectional cross-filtering relationship detected.".to_string(),
                recommendation: "Prefer single-direction filtering and use CROSSFILTER() only inside specific measures that require it."
                    .to_string(),
            });
        }
    }

    diags
}

/// Export a `VertiPaqReport` to a standard `.vpax` ZIP archive (`DaxVpaView.json` + `DaxModel.json`)
/// compatible with DAX Studio, VertiPaq Analyzer, and Bravo.
pub fn export_vpax(report: &VertiPaqReport, output_path: &Path) -> Result<u64, String> {
    crate::safety::validate_vpax_output_path(output_path)?;
    let file = std::fs::File::create(output_path)
        .map_err(|e| format!("Failed creating .vpax file '{}': {}", output_path.display(), e))?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let vpa_view = json!({
        "Model": {
            "ModelName": report.summary.model_name,
            "ExtractionDate": report.summary.collected_at_utc,
            "TotalSize": report.summary.total_size_bytes,
            "TableCount": report.summary.table_count,
            "ColumnCount": report.summary.column_count,
            "MeasureCount": report.summary.measure_count,
            "RelationshipCount": report.summary.relationship_count,
            "Generator": "Streamline Studio (streamline-dax)"
        },
        "Tables": report.tables.iter().map(|t| json!({
            "TableName": t.table_name,
            "RowsCount": t.row_count,
            "ColumnsCount": t.columns_count,
            "PartitionsCount": t.partitions_count,
            "TableSize": t.total_size_bytes,
            "ColumnsDataSize": t.data_size_bytes,
            "ColumnsDictionarySize": t.dictionary_size_bytes,
            "ColumnsHierarchySize": t.hierarchy_size_bytes,
            "RelationshipsSize": t.relationships_size_bytes,
            "PercentageDatabase": t.pct_of_model / 100.0,
            "ReferentialIntegrityViolationCount": t.ri_violations
        })).collect::<Vec<_>>(),
        "Columns": report.columns.iter().map(|c| json!({
            "TableName": c.table_name,
            "ColumnName": c.column_name,
            "DataType": c.data_type,
            "Encoding": c.encoding,
            "ColumnCardinality": c.cardinality,
            "DataSize": c.data_size_bytes,
            "DictionarySize": c.dictionary_size_bytes,
            "HierarchiesSize": c.hierarchy_size_bytes,
            "TotalSize": c.total_size_bytes,
            "PercentageTable": c.pct_of_table / 100.0,
            "PercentageDatabase": c.pct_of_model / 100.0,
            "SegmentsNumber": c.segments_count,
            "IsAvailableInMDX": c.is_available_in_mdx,
            "IsHidden": c.is_hidden
        })).collect::<Vec<_>>(),
        "Relationships": report.relationships.iter().map(|r| json!({
            "Name": r.name,
            "FromTableName": r.from_table,
            "FromColumnName": r.from_column,
            "ToTableName": r.to_table,
            "ToColumnName": r.to_column,
            "IsActive": r.is_active,
            "CrossFilteringBehavior": r.cross_filtering,
            "FromColumnCardinality": r.from_cardinality,
            "ToColumnCardinality": r.to_cardinality,
            "UsedSize": r.used_size_bytes,
            "MissingKeys": r.missing_keys
        })).collect::<Vec<_>>(),
        "Diagnostics": report.diagnostics
    });

    let vpa_bytes = serde_json::to_vec_pretty(&vpa_view)
        .map_err(|e| format!("Failed serializing DaxVpaView.json: {}", e))?;

    zip.start_file("DaxVpaView.json", opts)
        .map_err(|e| format!("ZIP write error: {}", e))?;
    zip.write_all(&vpa_bytes)
        .map_err(|e| format!("ZIP write error: {}", e))?;

    let model_meta = serde_json::to_vec_pretty(report)
        .map_err(|e| format!("Failed serializing DaxModel.json: {}", e))?;
    zip.start_file("DaxModel.json", opts)
        .map_err(|e| format!("ZIP write error: {}", e))?;
    zip.write_all(&model_meta)
        .map_err(|e| format!("ZIP write error: {}", e))?;

    zip.finish()
        .map_err(|e| format!("Failed finalizing .vpax archive: {}", e))?;

    let size = std::fs::metadata(output_path)
        .map(|m| m.len())
        .unwrap_or(0);
    Ok(size)
}

/// Import an existing `.vpax` ZIP archive (exported by Streamline Studio, DAX Studio, or Bravo)
/// into a `VertiPaqReport` for offline model analysis.
/// Enforces strict path/symlink checks, bounded entry counts (<= 256), and bounded entry sizes
/// (<= 32 MB) to defend against zip-bomb payloads and OOM amplification.
pub fn import_vpax(input_path: &Path) -> Result<VertiPaqReport, String> {
    use std::io::Read;

    crate::safety::validate_vpax_input_path(input_path)?;

    let started = Instant::now();
    let file = std::fs::File::open(input_path)
        .map_err(|e| format!("Failed opening .vpax file '{}': {}", input_path.display(), e))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("Invalid .vpax ZIP archive: {}", e))?;

    const MAX_VPAX_ENTRIES: usize = 256;
    const MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;

    if archive.len() > MAX_VPAX_ENTRIES {
        return Err(format!(
            "Refused .vpax archive with {} entries (max {}).",
            archive.len(),
            MAX_VPAX_ENTRIES
        ));
    }

    // Scan ZIP entry names once without decompressing
    let mut model_idx: Option<usize> = None;
    let mut vpa_idx: Option<usize> = None;
    for (idx, raw_name) in archive.file_names().enumerate() {
        let Ok(raw_str) = raw_name else {
            continue;
        };
        let ename = raw_str.trim_start_matches("./");
        if model_idx.is_none() && ename.eq_ignore_ascii_case("DaxModel.json") {
            model_idx = Some(idx);
        } else if vpa_idx.is_none() && ename.eq_ignore_ascii_case("DaxVpaView.json") {
            vpa_idx = Some(idx);
        }
    }

    let read_entry_by_idx =
        |arch: &mut zip::ZipArchive<std::fs::File>, idx: usize, label: &str| -> Result<Vec<u8>, String> {
            let entry = arch
                .by_index(idx)
                .map_err(|e| format!("Failed reading {} from .vpax: {}", label, e))?;
            let mut buf = Vec::new();
            entry
                .take(MAX_ENTRY_BYTES + 1)
                .read_to_end(&mut buf)
                .map_err(|e| format!("Failed decompressing {} from .vpax: {}", label, e))?;
            if buf.len() as u64 > MAX_ENTRY_BYTES {
                return Err(format!(
                    "Refused {} exceeding 32 MB uncompressed size limit.",
                    label
                ));
            }
            if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
                buf.drain(0..3);
            }
            Ok(buf)
        };

    // 1. Native Streamline Studio `DaxModel.json` (complete `VertiPaqReport` round-trip)
    if let Some(idx) = model_idx {
        if let Ok(raw_bytes) = read_entry_by_idx(&mut archive, idx, "DaxModel.json") {
            if let Ok(mut rep) = serde_json::from_slice::<VertiPaqReport>(&raw_bytes) {
                rep.summary.collection_ms = started.elapsed().as_millis() as u64;
                return Ok(rep);
            }
        }
    }

    // 2. Standard DAX Studio / Bravo / VertiPaq Analyzer `DaxVpaView.json`
    let vpa_i = vpa_idx.ok_or_else(|| {
        "Archive is missing DaxVpaView.json (not a valid .vpax VertiPaq Analyzer file).".to_string()
    })?;
    let raw_vpa_bytes = read_entry_by_idx(&mut archive, vpa_i, "DaxVpaView.json")?;
    let root: serde_json::Value = serde_json::from_slice(&raw_vpa_bytes)
        .map_err(|e| format!("Failed parsing DaxVpaView.json: {}", e))?;

    let fallback_name = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported Model")
        .to_string();

    let model_obj = root
        .get("Model")
        .or_else(|| root.get("Database"))
        .unwrap_or(&serde_json::Value::Null);
    let model_name = json_str(model_obj, &["ModelName", "Name", "DatabaseName"])
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name);
    let collected_at = json_str(model_obj, &["ExtractionDate", "Date"])
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());

    let mut tables: Vec<VertiPaqTableMetric> = Vec::new();
    if let Some(arr) = root.get("Tables").and_then(|v| v.as_array()) {
        for t in arr {
            let table_name = json_str(t, &["TableName", "Name"]).unwrap_or_default();
            if table_name.is_empty() {
                continue;
            }
            let data = json_u64(t, &["ColumnsDataSize", "DataSize"]);
            let dict = json_u64(t, &["ColumnsDictionarySize", "DictionarySize"]);
            let hier = json_u64(t, &["ColumnsHierarchySize", "ColumnsHierarchiesSize", "HierarchySize", "HierarchiesSize"]);
            let rels = json_u64(t, &["RelationshipsSize"]);
            let total = json_u64(t, &["TableSize", "TotalSize"]).max(
                data.saturating_add(dict)
                    .saturating_add(hier)
                    .saturating_add(rels),
            );
            let pct_raw = json_f64(t, &["PercentageDatabase", "PctOfModel"]);
            let pct = if pct_raw > 0.0 && pct_raw <= 1.0001 {
                round2(pct_raw * 100.0)
            } else {
                round2(pct_raw)
            };
            tables.push(VertiPaqTableMetric {
                table_name,
                row_count: json_u64(t, &["RowsCount", "RowCount"]),
                columns_count: json_u64(t, &["ColumnsCount", "ColumnCount"]) as usize,
                partitions_count: json_u64(t, &["PartitionsCount", "PartitionCount"]).max(1) as usize,
                data_size_bytes: data,
                dictionary_size_bytes: dict,
                hierarchy_size_bytes: hier,
                relationships_size_bytes: rels,
                total_size_bytes: total,
                pct_of_model: pct,
                ri_violations: json_u64(t, &["ReferentialIntegrityViolationCount", "RiViolations"]),
            });
        }
    }

    let mut columns: Vec<VertiPaqColumnMetric> = Vec::new();
    if let Some(arr) = root.get("Columns").and_then(|v| v.as_array()) {
        for c in arr {
            let table_name = json_str(c, &["TableName"]).unwrap_or_default();
            let column_name = json_str(c, &["ColumnName", "Name"]).unwrap_or_default();
            if column_name.is_empty() {
                continue;
            }
            let data = json_u64(c, &["DataSize"]);
            let dict = json_u64(c, &["DictionarySize"]);
            let hier = json_u64(c, &["HierarchiesSize", "HierarchySize"]);
            let total = json_u64(c, &["TotalSize"])
                .max(data.saturating_add(dict).saturating_add(hier));
            let pct_t_raw = json_f64(c, &["PercentageTable", "PctOfTable"]);
            let pct_m_raw = json_f64(c, &["PercentageDatabase", "PctOfModel"]);
            columns.push(VertiPaqColumnMetric {
                table_name,
                column_name,
                data_type: json_str(c, &["DataType"]).unwrap_or_else(|| "variant".to_string()),
                encoding: json_str(c, &["Encoding"]).unwrap_or_else(|| "Unknown".to_string()),
                cardinality: json_u64(c, &["ColumnCardinality", "Cardinality"]),
                data_size_bytes: data,
                dictionary_size_bytes: dict,
                hierarchy_size_bytes: hier,
                total_size_bytes: total,
                pct_of_table: if pct_t_raw > 0.0 && pct_t_raw <= 1.0001 {
                    round2(pct_t_raw * 100.0)
                } else {
                    round2(pct_t_raw)
                },
                pct_of_model: if pct_m_raw > 0.0 && pct_m_raw <= 1.0001 {
                    round2(pct_m_raw * 100.0)
                } else {
                    round2(pct_m_raw)
                },
                segments_count: json_u64(c, &["SegmentsNumber", "SegmentsCount"]).max(1),
                is_available_in_mdx: json_bool(c, &["IsAvailableInMDX"], true),
                is_hidden: json_bool(c, &["IsHidden"], false),
                column_type: json_str(c, &["ColumnType"]).unwrap_or_else(|| "Data".to_string()),
            });
        }
    }

    let mut relationships: Vec<VertiPaqRelationshipMetric> = Vec::new();
    if let Some(arr) = root.get("Relationships").and_then(|v| v.as_array()) {
        for r in arr {
            relationships.push(VertiPaqRelationshipMetric {
                name: json_str(r, &["Name", "RelationshipName"]).unwrap_or_default(),
                from_table: json_str(r, &["FromTableName", "FromTable"]).unwrap_or_default(),
                from_column: json_str(r, &["FromColumnName", "FromColumn"]).unwrap_or_default(),
                to_table: json_str(r, &["ToTableName", "ToTable"]).unwrap_or_default(),
                to_column: json_str(r, &["ToColumnName", "ToColumn"]).unwrap_or_default(),
                is_active: json_bool(r, &["IsActive"], true),
                cross_filtering: json_str(r, &["CrossFilteringBehavior", "CrossFiltering"])
                    .unwrap_or_else(|| "SingleDirection".to_string()),
                from_cardinality: json_u64(r, &["FromColumnCardinality", "FromCardinality"]),
                to_cardinality: json_u64(r, &["ToColumnCardinality", "ToCardinality"]),
                used_size_bytes: json_u64(r, &["UsedSize", "UsedSizeBytes"]),
                missing_keys: json_u64(r, &["MissingKeys"]),
                invalid_rows: json_u64(r, &["InvalidRows"]),
                ri_check_status: json_str(r, &["RiCheckStatus"]).unwrap_or_else(|| "unchecked".to_string()),
            });
        }
    }

    let sum_table_bytes: u64 = tables
        .iter()
        .map(|t| t.total_size_bytes)
        .fold(0u64, u64::saturating_add);
    let total_size_bytes = json_u64(model_obj, &["TotalSize", "Size"]).max(sum_table_bytes);
    if total_size_bytes > 0 {
        for t in &mut tables {
            if t.pct_of_model == 0.0 && t.total_size_bytes > 0 {
                t.pct_of_model = round2((t.total_size_bytes as f64 / total_size_bytes as f64) * 100.0);
            }
        }
        for c in &mut columns {
            if c.pct_of_model == 0.0 && c.total_size_bytes > 0 {
                c.pct_of_model = round2((c.total_size_bytes as f64 / total_size_bytes as f64) * 100.0);
            }
        }
    }
    tables.sort_by(|a, b| {
        b.total_size_bytes
            .cmp(&a.total_size_bytes)
            .then_with(|| b.row_count.cmp(&a.row_count))
    });
    columns.sort_by(|a, b| b.total_size_bytes.cmp(&a.total_size_bytes));

    let max_table_rows = tables.iter().map(|t| t.row_count).max().unwrap_or(0);
    let mut measures: Vec<crate::models::ModelMeasure> = Vec::new();
    if let Some(arr) = root.get("Measures").and_then(|v| v.as_array()) {
        for m in arr {
            let name = json_str(m, &["MeasureName", "Name"]).unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            measures.push(crate::models::ModelMeasure {
                id: String::new(),
                table_id: String::new(),
                table_name: json_str(m, &["TableName", "Table"]).unwrap_or_default(),
                name,
                expression: json_str(m, &["MeasureExpression", "Expression"]).unwrap_or_default(),
                format_string: json_str(m, &["FormatString"]).unwrap_or_default(),
                display_folder: json_str(m, &["DisplayFolder"]).unwrap_or_default(),
                is_hidden: json_bool(m, &["IsHidden"], false),
                description: json_str(m, &["Description"]).unwrap_or_default(),
            });
        }
    }
    let measure_count = (json_u64(model_obj, &["MeasureCount", "MeasuresCount"]) as usize).max(measures.len());

    let diagnostics = if let Some(arr) = root.get("Diagnostics").and_then(|v| v.as_array()) {
        arr.iter()
            .filter_map(|v| serde_json::from_value::<VertiPaqDiagnostic>(v.clone()).ok())
            .collect()
    } else {
        generate_diagnostics(&tables, &columns, &relationships)
    };

    Ok(VertiPaqReport {
        summary: VertiPaqSummary {
            model_name,
            collected_at_utc: collected_at,
            total_size_bytes,
            table_count: tables.len(),
            column_count: columns.len(),
            measure_count,
            relationship_count: relationships.len(),
            max_table_rows,
            dmv_only: true,
            collection_ms: started.elapsed().as_millis() as u64,
            storage_metrics_complete: tables.is_empty() || total_size_bytes > 0,
            ri_checked_count: 0,
            ri_skipped_count: 0,
            ri_failed_count: 0,
        },
        tables,
        columns,
        relationships,
        diagnostics,
        measures,
    })
}

fn json_str(v: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            return Some(s.to_string());
        }
    }
    None
}

fn json_u64(v: &serde_json::Value, keys: &[&str]) -> u64 {
    for k in keys {
        if let Some(x) = v.get(*k) {
            if let Some(n) = x.as_u64() {
                return n;
            }
            if let Some(f) = x.as_f64() {
                if f.is_finite() && f >= 0.0 {
                    return f.min(u64::MAX as f64) as u64;
                }
            }
            if let Some(s) = x.as_str() {
                if let Ok(n) = s.trim().parse::<u64>() {
                    return n;
                }
            }
        }
    }
    0
}

fn json_f64(v: &serde_json::Value, keys: &[&str]) -> f64 {
    for k in keys {
        if let Some(x) = v.get(*k) {
            if let Some(f) = x.as_f64() {
                if f.is_finite() {
                    return f;
                }
            }
            if let Some(s) = x.as_str() {
                if let Ok(f) = s.trim().parse::<f64>() {
                    if f.is_finite() {
                        return f;
                    }
                }
            }
        }
    }
    0.0
}

fn json_bool(v: &serde_json::Value, keys: &[&str], default: bool) -> bool {
    for k in keys {
        if let Some(b) = v.get(*k).and_then(|x| x.as_bool()) {
            return b;
        }
    }
    default
}

fn parse_u64(row: &HashMap<String, String>, key: &str) -> u64 {
    row.get(key)
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn map_encoding(raw: &str) -> String {
    match raw.trim() {
        "1" => "HASH".to_string(),
        "2" => "VALUE".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// Extract clean column name from `H$<TableName>$<ColumnName> (<digits>)` or `U$...`.
fn extract_hierarchy_column_name(table_id: &str, dim_name: &str) -> Option<String> {
    let rest = table_id
        .strip_prefix("H$")
        .or_else(|| table_id.strip_prefix("U$"))?;
    let prefix = format!("{}$", dim_name);
    let col_part = if rest
        .get(..prefix.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(&prefix))
        && rest.len() > prefix.len()
    {
        &rest[prefix.len()..]
    } else {
        rest.split_once('$')?.1
    };
    let clean = strip_internal_guid_suffix(col_part);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// Extract clean column name from `COLUMN_ID` like `Amount (1234)` -> `Amount`,
/// preserving legitimate parenthetical names like `Revenue (USD)`.
fn extract_column_name_from_segment(col_id: &str) -> String {
    strip_internal_guid_suffix(col_id)
}

fn strip_internal_guid_suffix(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(idx) = trimmed.rfind(" (") {
        if trimmed.ends_with(')') {
            let inside = &trimmed[idx + 2..trimmed.len() - 1];
            if !inside.is_empty() && inside.chars().all(|c| c.is_ascii_digit()) {
                return trimmed[..idx].trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelColumn, ModelRelationship, ModelTable};

    #[test]
    fn aggregates_vertipaq_metrics_and_exports_valid_vpax_zip() {
        let schema = ModelSchema {
            database_name: "SalesModel".to_string(),
            tables: vec![
                ModelTable {
                    id: "1".into(),
                    name: "Sales".into(),
                    description: "".into(),
                    is_hidden: false,
                    data_category: "".into(),
                    is_private: false,
                },
                ModelTable {
                    id: "2".into(),
                    name: "LocalDateTable_abc".into(),
                    description: "".into(),
                    is_hidden: true,
                    data_category: "Time".into(),
                    is_private: true,
                },
            ],
            columns: vec![
                ModelColumn {
                    id: "10".into(),
                    table_id: "1".into(),
                    table_name: "Sales".into(),
                    name: "OrderTimestamp".into(),
                    data_type: "datetime".into(),
                    column_type: "Data".into(),
                    expression: "".into(),
                    format_string: "".into(),
                    display_folder: "".into(),
                    is_hidden: true,
                    is_key: false,
                    is_available_in_mdx: true,
                    summarize_by: String::new(),
                    description: "".into(),
                },
            ],
            measures: vec![],
            relationships: vec![ModelRelationship {
                id: "r1".into(),
                name: "Sales_Date".into(),
                from_table: "Sales".into(),
                from_column: "OrderTimestamp".into(),
                to_table: "LocalDateTable_abc".into(),
                to_column: "Date".into(),
                is_active: true,
                cross_filtering: "BothDirections".into(),
                from_cardinality: "Many".into(),
                to_cardinality: "One".into(),
            }],
            partitions: vec![],
            calculation_groups: vec![],
        };

        let mut st_main = HashMap::new();
        st_main.insert("DIMENSION_NAME".into(), "Sales".into());
        st_main.insert("TABLE_ID".into(), "Sales (1)".into());
        st_main.insert("ROWS_COUNT".into(), "1500000".into());

        let mut st_hier = HashMap::new();
        st_hier.insert("DIMENSION_NAME".into(), "Sales".into());
        st_hier.insert("TABLE_ID".into(), "H$Sales$OrderTimestamp (10)".into());
        st_hier.insert("ROWS_COUNT".into(), "950000".into());

        let mut sc_basic = HashMap::new();
        sc_basic.insert("DIMENSION_NAME".into(), "Sales".into());
        sc_basic.insert("COLUMN_TYPE".into(), "BASIC_DATA".into());
        sc_basic.insert("ATTRIBUTE_NAME".into(), "OrderTimestamp".into());
        sc_basic.insert("DICTIONARY_SIZE".into(), "8000000".into());
        sc_basic.insert("COLUMN_ENCODING".into(), "1".into());

        let mut seg_data = HashMap::new();
        seg_data.insert("DIMENSION_NAME".into(), "Sales".into());
        seg_data.insert("TABLE_ID".into(), "Sales (1)".into());
        seg_data.insert("COLUMN_ID".into(), "OrderTimestamp (10)".into());
        seg_data.insert("USED_SIZE".into(), "4000000".into());

        let mut seg_hier = HashMap::new();
        seg_hier.insert("DIMENSION_NAME".into(), "Sales".into());
        seg_hier.insert("TABLE_ID".into(), "H$Sales$OrderTimestamp (10)".into());
        seg_hier.insert("COLUMN_ID".into(), "POS_TO_ID (10)".into());
        seg_hier.insert("USED_SIZE".into(), "3000000".into());

        let report = build_vertipaq_report(
            &schema,
            &[st_main, st_hier],
            &[sc_basic],
            &[seg_data, seg_hier],
            true,
            120,
        );

        assert_eq!(report.summary.total_size_bytes, 15_000_000);
        assert_eq!(report.tables[0].table_name, "Sales");
        assert_eq!(report.tables[0].row_count, 1_500_000);
        assert_eq!(report.columns[0].cardinality, 950_000);
        assert_eq!(report.columns[0].encoding, "HASH");
        assert!(report.diagnostics.iter().any(|d| d.category == "AutoDateTime"));
        assert!(report.diagnostics.iter().any(|d| d.category == "ColumnSize"));
        assert!(report.diagnostics.iter().any(|d| d.category == "IsAvailableInMDX"));
        assert!(report.diagnostics.iter().any(|d| d.category == "Relationship"));

        let tmp = std::env::temp_dir().join(format!("test_vpax_{}.vpax", uuid::Uuid::new_v4()));
        let bytes_written = export_vpax(&report, &tmp).unwrap();
        assert!(bytes_written > 100);
        let f = std::fs::File::open(&tmp).unwrap();
        let mut archive = zip::ZipArchive::new(f).unwrap();
        assert!(archive.by_name("DaxVpaView.json").is_ok());
        assert!(archive.by_name("DaxModel.json").is_ok());

        // Round-trip import_vpax on Streamline Studio .vpax
        let imported = import_vpax(&tmp).unwrap();
        assert_eq!(imported.summary.model_name, "SalesModel");
        assert_eq!(imported.summary.total_size_bytes, 15_000_000);
        assert_eq!(imported.tables.len(), report.tables.len());
        let _ = std::fs::remove_file(&tmp);

        // Import third-party DAX Studio / Bravo .vpax (DaxVpaView.json only + UTF-8 BOM)
        let tmp2 = std::env::temp_dir().join(format!("test_og_vpax_{}.vpax", uuid::Uuid::new_v4()));
        {
            let f2 = std::fs::File::create(&tmp2).unwrap();
            let mut zw = ZipWriter::new(f2);
            let opts = SimpleFileOptions::default();
            zw.start_file("DaxVpaView.json", opts).unwrap();
            let bom_json = "\u{feff}{\"Model\":{\"ModelName\":\"ExternalModel\",\"MeasureCount\":12},\"Tables\":[{\"TableName\":\"FactOrders\",\"RowsCount\":50000,\"ColumnsCount\":5,\"ColumnsDataSize\":2000,\"ColumnsDictionarySize\":8000,\"TableSize\":10000}],\"Columns\":[{\"TableName\":\"FactOrders\",\"ColumnName\":\"OrderId\",\"DataType\":\"Int64\",\"Encoding\":\"HASH\",\"ColumnCardinality\":50000,\"DataSize\":2000,\"DictionarySize\":8000,\"TotalSize\":10000}],\"Relationships\":[]}";
            zw.write_all(bom_json.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let ext = import_vpax(&tmp2).unwrap();
        assert_eq!(ext.summary.model_name, "ExternalModel");
        assert_eq!(ext.summary.total_size_bytes, 10_000);
        assert_eq!(ext.summary.measure_count, 12);
        assert_eq!(ext.tables[0].table_name, "FactOrders");
        assert_eq!(ext.tables[0].pct_of_model, 100.0);
        assert_eq!(ext.columns[0].cardinality, 50_000);
        let _ = std::fs::remove_file(&tmp2);
    }
}
