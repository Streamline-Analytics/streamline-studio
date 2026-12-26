//! `.vpax` Before vs. After Diff Engine.
//!
//! Compares two `VertiPaqReport` snapshots (from `.vpax` archives or live Semantic Models)
//! across summary totals, tables, columns (bytes, cardinality, encoding changes), measures
//! (added / removed / expression modified), RI violations, and resolved vs. new diagnostics.

use crate::models::{
    VertiPaqColumnMetric, VertiPaqDiagnostic, VertiPaqReport, VertiPaqTableMetric, VpaxColumnDiff,
    VpaxDiagnosticDiff, VpaxDiffReport, VpaxDiffSummary, VpaxMeasureDiff, VpaxTableDiff,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Compare two `.vpax` archive files on disk (with full path/symlink/zip-bomb protection).
pub fn diff_vpax_files(before_path: &Path, after_path: &Path) -> Result<VpaxDiffReport, String> {
    let before = crate::vertipaq::import_vpax(before_path)?;
    let after = crate::vertipaq::import_vpax(after_path)?;
    Ok(diff_vpax_reports(&before, &after))
}

/// Pure, deterministic comparison of two `VertiPaqReport` snapshots.
pub fn diff_vpax_reports(before: &VertiPaqReport, after: &VertiPaqReport) -> VpaxDiffReport {
    // 1. Tables diff
    let before_tables: HashMap<String, &VertiPaqTableMetric> = before
        .tables
        .iter()
        .map(|t| (t.table_name.to_ascii_lowercase(), t))
        .collect();
    let after_tables: HashMap<String, &VertiPaqTableMetric> = after
        .tables
        .iter()
        .map(|t| (t.table_name.to_ascii_lowercase(), t))
        .collect();

    let mut table_keys: Vec<String> = before_tables
        .keys()
        .chain(after_tables.keys())
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    table_keys.sort();

    let mut tables = Vec::with_capacity(table_keys.len());
    for key in table_keys {
        match (before_tables.get(&key), after_tables.get(&key)) {
            (Some(b), Some(a)) => {
                let bytes_delta = signed_delta(b.total_size_bytes, a.total_size_bytes);
                let rows_delta = signed_delta(b.row_count, a.row_count);
                let data_delta = signed_delta(b.data_size_bytes, a.data_size_bytes);
                let dict_delta = signed_delta(b.dictionary_size_bytes, a.dictionary_size_bytes);
                let hier_delta = signed_delta(b.hierarchy_size_bytes, a.hierarchy_size_bytes);
                let status = if bytes_delta == 0
                    && rows_delta == 0
                    && data_delta == 0
                    && dict_delta == 0
                    && hier_delta == 0
                {
                    "unchanged"
                } else {
                    "changed"
                };
                tables.push(VpaxTableDiff {
                    table_name: a.table_name.clone(),
                    status: status.to_string(),
                    before_rows: b.row_count,
                    after_rows: a.row_count,
                    rows_delta,
                    before_bytes: b.total_size_bytes,
                    after_bytes: a.total_size_bytes,
                    bytes_delta,
                    bytes_delta_pct: pct_delta(b.total_size_bytes, a.total_size_bytes),
                    data_delta_bytes: data_delta,
                    dict_delta_bytes: dict_delta,
                    hier_delta_bytes: hier_delta,
                });
            }
            (None, Some(a)) => {
                tables.push(VpaxTableDiff {
                    table_name: a.table_name.clone(),
                    status: "added".to_string(),
                    before_rows: 0,
                    after_rows: a.row_count,
                    rows_delta: clamp_i64(a.row_count),
                    before_bytes: 0,
                    after_bytes: a.total_size_bytes,
                    bytes_delta: clamp_i64(a.total_size_bytes),
                    bytes_delta_pct: if a.total_size_bytes > 0 { 100.0 } else { 0.0 },
                    data_delta_bytes: clamp_i64(a.data_size_bytes),
                    dict_delta_bytes: clamp_i64(a.dictionary_size_bytes),
                    hier_delta_bytes: clamp_i64(a.hierarchy_size_bytes),
                });
            }
            (Some(b), None) => {
                tables.push(VpaxTableDiff {
                    table_name: b.table_name.clone(),
                    status: "removed".to_string(),
                    before_rows: b.row_count,
                    after_rows: 0,
                    rows_delta: -clamp_i64(b.row_count),
                    before_bytes: b.total_size_bytes,
                    after_bytes: 0,
                    bytes_delta: -clamp_i64(b.total_size_bytes),
                    bytes_delta_pct: if b.total_size_bytes > 0 { -100.0 } else { 0.0 },
                    data_delta_bytes: -clamp_i64(b.data_size_bytes),
                    dict_delta_bytes: -clamp_i64(b.dictionary_size_bytes),
                    hier_delta_bytes: -clamp_i64(b.hierarchy_size_bytes),
                });
            }
            (None, None) => {}
        }
    }
    tables.sort_by(|a, b| {
        b.bytes_delta
            .unsigned_abs()
            .cmp(&a.bytes_delta.unsigned_abs())
            .then_with(|| a.table_name.cmp(&b.table_name))
    });

    // 2. Columns diff
    let before_cols: HashMap<(String, String), &VertiPaqColumnMetric> = before
        .columns
        .iter()
        .map(|c| {
            (
                (c.table_name.to_ascii_lowercase(), c.column_name.to_ascii_lowercase()),
                c,
            )
        })
        .collect();
    let after_cols: HashMap<(String, String), &VertiPaqColumnMetric> = after
        .columns
        .iter()
        .map(|c| {
            (
                (c.table_name.to_ascii_lowercase(), c.column_name.to_ascii_lowercase()),
                c,
            )
        })
        .collect();

    let mut col_keys: Vec<(String, String)> = before_cols
        .keys()
        .chain(after_cols.keys())
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    col_keys.sort();

    let mut columns = Vec::with_capacity(col_keys.len());
    for key in col_keys {
        match (before_cols.get(&key), after_cols.get(&key)) {
            (Some(b), Some(a)) => {
                let bytes_delta = signed_delta(b.total_size_bytes, a.total_size_bytes);
                let card_delta = signed_delta(b.cardinality, a.cardinality);
                let enc_changed = !b.encoding.eq_ignore_ascii_case(&a.encoding);
                let status = if bytes_delta == 0 && card_delta == 0 && !enc_changed {
                    "unchanged"
                } else {
                    "changed"
                };
                columns.push(VpaxColumnDiff {
                    table_name: a.table_name.clone(),
                    column_name: a.column_name.clone(),
                    status: status.to_string(),
                    before_cardinality: b.cardinality,
                    after_cardinality: a.cardinality,
                    cardinality_delta: card_delta,
                    before_bytes: b.total_size_bytes,
                    after_bytes: a.total_size_bytes,
                    bytes_delta,
                    before_encoding: b.encoding.clone(),
                    after_encoding: a.encoding.clone(),
                    encoding_changed: enc_changed,
                });
            }
            (None, Some(a)) => {
                columns.push(VpaxColumnDiff {
                    table_name: a.table_name.clone(),
                    column_name: a.column_name.clone(),
                    status: "added".to_string(),
                    before_cardinality: 0,
                    after_cardinality: a.cardinality,
                    cardinality_delta: clamp_i64(a.cardinality),
                    before_bytes: 0,
                    after_bytes: a.total_size_bytes,
                    bytes_delta: clamp_i64(a.total_size_bytes),
                    before_encoding: String::new(),
                    after_encoding: a.encoding.clone(),
                    encoding_changed: false,
                });
            }
            (Some(b), None) => {
                columns.push(VpaxColumnDiff {
                    table_name: b.table_name.clone(),
                    column_name: b.column_name.clone(),
                    status: "removed".to_string(),
                    before_cardinality: b.cardinality,
                    after_cardinality: 0,
                    cardinality_delta: -clamp_i64(b.cardinality),
                    before_bytes: b.total_size_bytes,
                    after_bytes: 0,
                    bytes_delta: -clamp_i64(b.total_size_bytes),
                    before_encoding: b.encoding.clone(),
                    after_encoding: String::new(),
                    encoding_changed: false,
                });
            }
            (None, None) => {}
        }
    }
    columns.sort_by(|a, b| {
        b.bytes_delta
            .unsigned_abs()
            .cmp(&a.bytes_delta.unsigned_abs())
            .then_with(|| a.table_name.cmp(&b.table_name))
            .then_with(|| a.column_name.cmp(&b.column_name))
    });

    // 3. Measures diff (when measure definitions are embedded in the .vpax snapshots)
    let before_meas: HashMap<(String, String), &crate::models::ModelMeasure> = before
        .measures
        .iter()
        .map(|m| ((m.table_name.to_ascii_lowercase(), m.name.to_ascii_lowercase()), m))
        .collect();
    let after_meas: HashMap<(String, String), &crate::models::ModelMeasure> = after
        .measures
        .iter()
        .map(|m| ((m.table_name.to_ascii_lowercase(), m.name.to_ascii_lowercase()), m))
        .collect();

    let mut meas_keys: Vec<(String, String)> = before_meas
        .keys()
        .chain(after_meas.keys())
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    meas_keys.sort();

    let mut measures = Vec::new();
    for key in meas_keys {
        match (before_meas.get(&key), after_meas.get(&key)) {
            (Some(b), Some(a)) => {
                if normalize_expr(&b.expression) != normalize_expr(&a.expression) {
                    measures.push(VpaxMeasureDiff {
                        table_name: a.table_name.clone(),
                        measure_name: a.name.clone(),
                        status: "modified".to_string(),
                        before_expression: b.expression.clone(),
                        after_expression: a.expression.clone(),
                    });
                }
            }
            (None, Some(a)) => {
                measures.push(VpaxMeasureDiff {
                    table_name: a.table_name.clone(),
                    measure_name: a.name.clone(),
                    status: "added".to_string(),
                    before_expression: String::new(),
                    after_expression: a.expression.clone(),
                });
            }
            (Some(b), None) => {
                measures.push(VpaxMeasureDiff {
                    table_name: b.table_name.clone(),
                    measure_name: b.name.clone(),
                    status: "removed".to_string(),
                    before_expression: b.expression.clone(),
                    after_expression: String::new(),
                });
            }
            (None, None) => {}
        }
    }

    // 4. Diagnostics diff (resolved vs. newly introduced)
    let diag_key = |d: &VertiPaqDiagnostic| -> (String, String, String) {
        (
            d.category.to_ascii_lowercase(),
            d.object.to_ascii_lowercase(),
            d.severity.to_ascii_lowercase(),
        )
    };
    let before_diag_keys: HashSet<(String, String, String)> =
        before.diagnostics.iter().map(diag_key).collect();
    let after_diag_keys: HashSet<(String, String, String)> =
        after.diagnostics.iter().map(diag_key).collect();

    let resolved: Vec<VertiPaqDiagnostic> = before
        .diagnostics
        .iter()
        .filter(|d| !after_diag_keys.contains(&diag_key(d)))
        .cloned()
        .collect();
    let added: Vec<VertiPaqDiagnostic> = after
        .diagnostics
        .iter()
        .filter(|d| !before_diag_keys.contains(&diag_key(d)))
        .cloned()
        .collect();
    let persisting_count = after.diagnostics.len().saturating_sub(added.len());

    // 5. RI violations totals
    let ri_before: u64 = before
        .tables
        .iter()
        .map(|t| t.ri_violations)
        .fold(0u64, u64::saturating_add)
        .max(
            before
                .relationships
                .iter()
                .map(|r| r.missing_keys)
                .fold(0u64, u64::saturating_add),
        );
    let ri_after: u64 = after
        .tables
        .iter()
        .map(|t| t.ri_violations)
        .fold(0u64, u64::saturating_add)
        .max(
            after
                .relationships
                .iter()
                .map(|r| r.missing_keys)
                .fold(0u64, u64::saturating_add),
        );

    // M12: Suppress misleading memory deltas when either capture had incomplete storage DMV metrics
    let storage_incomplete =
        !before.summary.storage_metrics_complete || !after.summary.storage_metrics_complete;
    let (size_delta_bytes, size_delta_pct) = if storage_incomplete {
        (0, 0.0)
    } else {
        (
            signed_delta(before.summary.total_size_bytes, after.summary.total_size_bytes),
            pct_delta(before.summary.total_size_bytes, after.summary.total_size_bytes),
        )
    };

    let summary = VpaxDiffSummary {
        before_model: before.summary.model_name.clone(),
        after_model: after.summary.model_name.clone(),
        before_collected_at: before.summary.collected_at_utc.clone(),
        after_collected_at: after.summary.collected_at_utc.clone(),
        before_size_bytes: before.summary.total_size_bytes,
        after_size_bytes: after.summary.total_size_bytes,
        size_delta_bytes,
        size_delta_pct,
        before_table_count: before.summary.table_count,
        after_table_count: after.summary.table_count,
        table_count_delta: after.summary.table_count as i64 - before.summary.table_count as i64,
        before_column_count: before.summary.column_count,
        after_column_count: after.summary.column_count,
        column_count_delta: after.summary.column_count as i64 - before.summary.column_count as i64,
        before_measure_count: before.summary.measure_count,
        after_measure_count: after.summary.measure_count,
        measure_count_delta: after.summary.measure_count as i64
            - before.summary.measure_count as i64,
        before_relationship_count: before.summary.relationship_count,
        after_relationship_count: after.summary.relationship_count,
        relationship_count_delta: after.summary.relationship_count as i64
            - before.summary.relationship_count as i64,
        ri_violations_before: ri_before,
        ri_violations_after: ri_after,
        ri_violations_delta: signed_delta(ri_before, ri_after),
        diagnostics_resolved: resolved.len(),
        diagnostics_added: added.len(),
        storage_metrics_incomplete: storage_incomplete,
    };

    VpaxDiffReport {
        summary,
        tables,
        columns,
        measures,
        diagnostics: VpaxDiagnosticDiff {
            resolved,
            added,
            persisting_count,
        },
    }
}

fn clamp_i64(v: u64) -> i64 {
    v.min(i64::MAX as u64) as i64
}

fn signed_delta(before: u64, after: u64) -> i64 {
    if after >= before {
        clamp_i64(after - before)
    } else {
        -clamp_i64(before - after)
    }
}

fn pct_delta(before: u64, after: u64) -> f64 {
    if before == 0 {
        if after == 0 {
            0.0
        } else {
            100.0
        }
    } else {
        let pct = ((after as f64 - before as f64) / before as f64) * 100.0;
        (pct * 100.0).round() / 100.0
    }
}

fn normalize_expr(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModelMeasure, VertiPaqSummary};

    fn sample_report(
        size: u64,
        col_bytes: u64,
        encoding: &str,
        expr: &str,
        diags: Vec<VertiPaqDiagnostic>,
    ) -> VertiPaqReport {
        VertiPaqReport {
            summary: VertiPaqSummary {
                model_name: "Sales".into(),
                collected_at_utc: "2026-12-20T00:00:00Z".into(),
                total_size_bytes: size,
                table_count: 1,
                column_count: 1,
                measure_count: 1,
                relationship_count: 0,
                max_table_rows: 1_000_000,
                dmv_only: true,
                collection_ms: 100,
                storage_metrics_complete: true,
                ri_checked_count: 0,
                ri_skipped_count: 0,
                ri_failed_count: 0,
            },
            tables: vec![VertiPaqTableMetric {
                table_name: "Sales".into(),
                row_count: 1_000_000,
                columns_count: 1,
                partitions_count: 1,
                data_size_bytes: col_bytes,
                dictionary_size_bytes: 0,
                hierarchy_size_bytes: 0,
                relationships_size_bytes: 0,
                total_size_bytes: size,
                pct_of_model: 100.0,
                ri_violations: 0,
            }],
            columns: vec![VertiPaqColumnMetric {
                table_name: "Sales".into(),
                column_name: "Amount".into(),
                data_type: "decimal".into(),
                encoding: encoding.into(),
                cardinality: 50_000,
                data_size_bytes: col_bytes,
                dictionary_size_bytes: 0,
                hierarchy_size_bytes: 0,
                total_size_bytes: col_bytes,
                pct_of_table: 100.0,
                pct_of_model: 100.0,
                segments_count: 1,
                is_available_in_mdx: true,
                is_hidden: false,
                column_type: "Data".into(),
            }],
            relationships: vec![],
            diagnostics: diags,
            measures: vec![ModelMeasure {
                id: "1".into(),
                table_id: "1".into(),
                table_name: "Sales".into(),
                name: "Revenue".into(),
                expression: expr.into(),
                format_string: "$#,0".into(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
        }
    }

    #[test]
    fn computes_size_savings_encoding_changes_measure_diffs_and_resolved_diags() {
        let diag = VertiPaqDiagnostic {
            severity: "high".into(),
            category: "AutoDateTime".into(),
            object: "LocalDateTable_1".into(),
            message: "AutoDateTime bloat".into(),
            recommendation: "Disable AutoDateTime".into(),
        };
        let before = sample_report(100_000_000, 80_000_000, "HASH", "SUM(Sales[Amount]) / 100", vec![diag]);
        let after = sample_report(60_000_000, 40_000_000, "VALUE", "DIVIDE(SUM('Sales'[Amount]), 100)", vec![]);

        let diff = diff_vpax_reports(&before, &after);
        assert_eq!(diff.summary.size_delta_bytes, -40_000_000);
        assert_eq!(diff.summary.size_delta_pct, -40.0);
        assert_eq!(diff.summary.diagnostics_resolved, 1);
        assert_eq!(diff.summary.diagnostics_added, 0);
        assert_eq!(diff.columns.len(), 1);
        assert!(diff.columns[0].encoding_changed);
        assert_eq!(diff.columns[0].bytes_delta, -40_000_000);
        assert_eq!(diff.measures.len(), 1);
        assert_eq!(diff.measures[0].status, "modified");
    }
}
