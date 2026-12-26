//! Model Memory & Schema Drift Snapshots (v1.0.0).
//!
//! Saves lightweight timestamped JSON snapshots under `<data_dir>/snapshots/` capturing
//! VertiPaq memory, table row counts, BPA health score, columns, and DAX measure hashes
//! so teams can track model bloat, row spikes, and schema/DAX drift over time.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use streamline_dax::models::{BpaReport, ModelSchema, VertiPaqReport};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotTableEntry {
    pub name: String,
    pub rows: u64,
    pub total_bytes: u64,
    pub column_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotColumnEntry {
    pub table_name: String,
    pub name: String,
    pub data_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotMeasureEntry {
    pub table_name: String,
    pub name: String,
    pub expression_hash: String,
    pub expression: String,
}

fn default_true_snapshot() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDriftSnapshot {
    pub id: String,
    pub model_name: String,
    pub connection_name: String,
    pub captured_at_utc: String,
    pub total_size_bytes: u64,
    pub table_count: usize,
    pub column_count: usize,
    pub measure_count: usize,
    pub relationship_count: usize,
    pub ri_violations: u64,
    pub bpa_health_score: Option<u8>,
    pub bpa_error_count: usize,
    pub bpa_warning_count: usize,
    /// M12: False when storage DMVs were absent/failed (e.g. offline TMDL or DMV error)
    #[serde(default = "default_true_snapshot")]
    pub storage_metrics_complete: bool,
    #[serde(default)]
    pub tables: Vec<SnapshotTableEntry>,
    #[serde(default)]
    pub columns: Vec<SnapshotColumnEntry>,
    #[serde(default)]
    pub measures: Vec<SnapshotMeasureEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableDriftItem {
    pub table_name: String,
    /// "added" | "removed" | "changed"
    pub status: String,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub bytes_delta: i64,
    pub before_rows: u64,
    pub after_rows: u64,
    pub rows_delta: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaDriftItem {
    /// "column" | "measure"
    pub object_type: String,
    pub table_name: String,
    pub name: String,
    /// "added" | "removed" | "modified"
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDriftDiff {
    pub before_id: String,
    pub after_id: String,
    pub model_name: String,
    pub before_captured_at: String,
    pub after_captured_at: String,
    pub before_size_bytes: u64,
    pub after_size_bytes: u64,
    pub size_delta_bytes: i64,
    pub size_delta_pct: f64,
    pub bpa_score_delta: Option<i16>,
    pub table_drifts: Vec<TableDriftItem>,
    pub schema_drifts: Vec<SchemaDriftItem>,
    /// M12: True when either snapshot lacked complete storage DMV metrics (size deltas suppressed)
    #[serde(default)]
    pub storage_metrics_incomplete: bool,
}

const MAX_SNAPSHOT_FILE_BYTES: u64 = 16 * 1024 * 1024;

fn snapshots_dir() -> Result<PathBuf, String> {
    let dir = crate::store::data_dir().join("snapshots");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create snapshots directory: {}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

fn validate_snapshot_id(id: &str) -> Result<&str, String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 96
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("Invalid snapshot ID '{}'.", id));
    }
    Ok(trimmed)
}

fn hash_expr(expr: &str) -> String {
    let digest = Sha256::digest(expr.trim().as_bytes());
    digest.iter().take(8).map(|b| format!("{:02x}", b)).collect()
}

fn slug_prefix(s: &str, max_len: usize) -> String {
    let out: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "model".to_string()
    } else {
        trimmed.chars().take(max_len).collect()
    }
}

fn signed_delta_u64(after: u64, before: u64) -> i64 {
    let diff = (after as i128) - (before as i128);
    diff.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Build a `ModelDriftSnapshot` from live/offline schema + VertiPaq + BPA data.
pub fn build_snapshot(
    model_name: &str,
    connection_name: &str,
    schema: Option<&ModelSchema>,
    vertipaq: Option<&VertiPaqReport>,
    bpa: Option<&BpaReport>,
) -> ModelDriftSnapshot {
    let now = chrono::Utc::now();
    let rand_suffix = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let id = format!(
        "{}_{}_{}",
        slug_prefix(model_name, 32),
        now.format("%Y%m%dT%H%M%SZ"),
        rand_suffix
    );

    let mut tables = Vec::new();
    let mut columns = Vec::new();
    let mut measures = Vec::new();

    if let Some(vp) = vertipaq {
        for t in &vp.tables {
            tables.push(SnapshotTableEntry {
                name: t.table_name.clone(),
                rows: t.row_count,
                total_bytes: t.total_size_bytes,
                column_count: t.columns_count,
            });
        }
    } else if let Some(sc) = schema {
        for t in &sc.tables {
            if t.is_private {
                continue;
            }
            let c_cnt = sc.columns.iter().filter(|c| c.table_name == t.name).count();
            tables.push(SnapshotTableEntry {
                name: t.name.clone(),
                rows: 0,
                total_bytes: 0,
                column_count: c_cnt,
            });
        }
    }

    if let Some(sc) = schema {
        for c in &sc.columns {
            columns.push(SnapshotColumnEntry {
                table_name: c.table_name.clone(),
                name: c.name.clone(),
                data_type: c.data_type.clone(),
            });
        }
        for m in &sc.measures {
            measures.push(SnapshotMeasureEntry {
                table_name: m.table_name.clone(),
                name: m.name.clone(),
                expression_hash: hash_expr(&m.expression),
                expression: m.expression.clone(),
            });
        }
    }

    let total_size_bytes = vertipaq.map(|v| v.summary.total_size_bytes).unwrap_or(0);
    let table_count = vertipaq.map(|v| v.summary.table_count).unwrap_or(tables.len());
    let column_count = vertipaq.map(|v| v.summary.column_count).unwrap_or(columns.len());
    let measure_count = vertipaq.map(|v| v.summary.measure_count).unwrap_or(measures.len());
    let relationship_count = vertipaq
        .map(|v| v.summary.relationship_count)
        .or_else(|| schema.map(|s| s.relationships.len()))
        .unwrap_or(0);
    let ri_violations = vertipaq
        .map(|v| v.tables.iter().map(|t| t.ri_violations).sum())
        .unwrap_or(0);

    let storage_metrics_complete = vertipaq
        .map(|v| v.summary.storage_metrics_complete)
        .unwrap_or(false);

    ModelDriftSnapshot {
        id,
        model_name: model_name.trim().to_string(),
        connection_name: connection_name.trim().to_string(),
        captured_at_utc: now.to_rfc3339(),
        total_size_bytes,
        table_count,
        column_count,
        measure_count,
        relationship_count,
        ri_violations,
        bpa_health_score: bpa.map(|b| b.health_score),
        bpa_error_count: bpa.map(|b| b.error_count).unwrap_or(0),
        bpa_warning_count: bpa.map(|b| b.warning_count).unwrap_or(0),
        storage_metrics_complete,
        tables,
        columns,
        measures,
    }
}

/// Persist a snapshot atomically to `<data_dir>/snapshots/<id>.json`.
pub fn save_snapshot(snapshot: &ModelDriftSnapshot) -> Result<PathBuf, String> {
    let dir = snapshots_dir()?;
    let safe_id = validate_snapshot_id(&snapshot.id)?;
    let target = dir.join(format!("{}.json", safe_id));
    let tmp = dir.join(format!(".{}.tmp.{}", safe_id, uuid::Uuid::new_v4()));
    let json = serde_json::to_string_pretty(snapshot)
        .map_err(|e| format!("Failed serializing snapshot: {}", e))?;
    std::fs::write(&tmp, json.as_bytes()).map_err(|e| format!("Failed writing snapshot: {}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("Failed committing snapshot: {}", e)
    })?;
    Ok(target)
}

fn read_regular_snapshot_file(path: &PathBuf) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect snapshot '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("Refused symlink or non-regular snapshot '{}'.", path.display()));
    }
    if meta.len() > MAX_SNAPSHOT_FILE_BYTES {
        return Err(format!("Snapshot '{}' exceeds 16 MB safety cap.", path.display()));
    }
    std::fs::read_to_string(path).map_err(|e| format!("Failed reading snapshot: {}", e))
}

/// List saved snapshots (newest first), optionally filtered by model name.
pub fn list_snapshots(model_filter: Option<&str>) -> Result<Vec<ModelDriftSnapshot>, String> {
    let dir = snapshots_dir()?;
    let mut out = Vec::new();
    let filter_low = model_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let entries = std::fs::read_dir(&dir).map_err(|e| format!("Cannot read snapshots: {}", e))?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = read_regular_snapshot_file(&p) {
            if let Ok(snap) = serde_json::from_str::<ModelDriftSnapshot>(&raw) {
                if let Some(ref f) = filter_low {
                    if !snap.model_name.to_ascii_lowercase().contains(f) {
                        continue;
                    }
                }
                out.push(snap);
            }
        }
    }
    out.sort_by(|a, b| b.captured_at_utc.cmp(&a.captured_at_utc));
    Ok(out)
}

/// Load a saved snapshot by ID.
pub fn load_snapshot_by_id(id: &str) -> Result<ModelDriftSnapshot, String> {
    let dir = snapshots_dir()?;
    let safe_id = validate_snapshot_id(id)?;
    let path = dir.join(format!("{}.json", safe_id));
    let raw = read_regular_snapshot_file(&path)
        .map_err(|e| format!("Snapshot '{}' not found: {}", id, e))?;
    serde_json::from_str(&raw).map_err(|e| format!("Corrupt snapshot '{}': {}", id, e))
}

/// Compare two snapshots (or saved baseline vs live snapshot) to detect memory bloat & schema/DAX drift.
pub fn diff_snapshots(before: &ModelDriftSnapshot, after: &ModelDriftSnapshot) -> ModelDriftDiff {
    let storage_metrics_incomplete = !before.storage_metrics_complete || !after.storage_metrics_complete;
    let (size_delta, size_delta_pct) = if storage_metrics_incomplete {
        (0, 0.0)
    } else {
        let sd = signed_delta_u64(after.total_size_bytes, before.total_size_bytes);
        let pct = if before.total_size_bytes == 0 {
            if after.total_size_bytes == 0 {
                0.0
            } else {
                100.0
            }
        } else {
            let p = (sd as f64 / before.total_size_bytes as f64) * 100.0;
            (p * 100.0).round() / 100.0
        };
        (sd, pct)
    };
    let bpa_score_delta = match (before.bpa_health_score, after.bpa_health_score) {
        (Some(b), Some(a)) => Some(a as i16 - b as i16),
        _ => None,
    };

    // Table memory & row drift
    let before_t: HashMap<String, &SnapshotTableEntry> = before
        .tables
        .iter()
        .map(|t| (t.name.to_ascii_lowercase(), t))
        .collect();
    let after_t: HashMap<String, &SnapshotTableEntry> = after
        .tables
        .iter()
        .map(|t| (t.name.to_ascii_lowercase(), t))
        .collect();
    let mut table_drifts = Vec::new();
    for (k, at) in &after_t {
        match before_t.get(k) {
            None => table_drifts.push(TableDriftItem {
                table_name: at.name.clone(),
                status: "added".to_string(),
                before_bytes: 0,
                after_bytes: at.total_bytes,
                bytes_delta: signed_delta_u64(at.total_bytes, 0),
                before_rows: 0,
                after_rows: at.rows,
                rows_delta: signed_delta_u64(at.rows, 0),
            }),
            Some(bt) => {
                let bd = signed_delta_u64(at.total_bytes, bt.total_bytes);
                let rd = signed_delta_u64(at.rows, bt.rows);
                if bd != 0 || rd != 0 {
                    table_drifts.push(TableDriftItem {
                        table_name: at.name.clone(),
                        status: "changed".to_string(),
                        before_bytes: bt.total_bytes,
                        after_bytes: at.total_bytes,
                        bytes_delta: bd,
                        before_rows: bt.rows,
                        after_rows: at.rows,
                        rows_delta: rd,
                    });
                }
            }
        }
    }
    for (k, bt) in &before_t {
        if !after_t.contains_key(k) {
            table_drifts.push(TableDriftItem {
                table_name: bt.name.clone(),
                status: "removed".to_string(),
                before_bytes: bt.total_bytes,
                after_bytes: 0,
                bytes_delta: signed_delta_u64(0, bt.total_bytes),
                before_rows: bt.rows,
                after_rows: 0,
                rows_delta: signed_delta_u64(0, bt.rows),
            });
        }
    }
    table_drifts.sort_by(|a, b| b.bytes_delta.unsigned_abs().cmp(&a.bytes_delta.unsigned_abs()));

    // Column & Measure drift
    let mut schema_drifts = Vec::new();
    let before_c: HashMap<(String, String), &SnapshotColumnEntry> = before
        .columns
        .iter()
        .map(|c| ((c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()), c))
        .collect();
    let after_c: HashMap<(String, String), &SnapshotColumnEntry> = after
        .columns
        .iter()
        .map(|c| ((c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()), c))
        .collect();
    for (k, ac) in &after_c {
        match before_c.get(k) {
            None => schema_drifts.push(SchemaDriftItem {
                object_type: "column".to_string(),
                table_name: ac.table_name.clone(),
                name: ac.name.clone(),
                status: "added".to_string(),
                detail: format!("Added column ({})", ac.data_type),
            }),
            Some(bc) if !bc.data_type.eq_ignore_ascii_case(&ac.data_type) => {
                schema_drifts.push(SchemaDriftItem {
                    object_type: "column".to_string(),
                    table_name: ac.table_name.clone(),
                    name: ac.name.clone(),
                    status: "modified".to_string(),
                    detail: format!("Type changed: {} -> {}", bc.data_type, ac.data_type),
                });
            }
            _ => {}
        }
    }
    for (k, bc) in &before_c {
        if !after_c.contains_key(k) {
            schema_drifts.push(SchemaDriftItem {
                object_type: "column".to_string(),
                table_name: bc.table_name.clone(),
                name: bc.name.clone(),
                status: "removed".to_string(),
                detail: format!("Removed column ({})", bc.data_type),
            });
        }
    }

    let before_m: HashMap<(String, String), &SnapshotMeasureEntry> = before
        .measures
        .iter()
        .map(|m| ((m.table_name.to_ascii_lowercase(), m.name.to_ascii_lowercase()), m))
        .collect();
    let after_m: HashMap<(String, String), &SnapshotMeasureEntry> = after
        .measures
        .iter()
        .map(|m| ((m.table_name.to_ascii_lowercase(), m.name.to_ascii_lowercase()), m))
        .collect();
    for (k, am) in &after_m {
        match before_m.get(k) {
            None => schema_drifts.push(SchemaDriftItem {
                object_type: "measure".to_string(),
                table_name: am.table_name.clone(),
                name: am.name.clone(),
                status: "added".to_string(),
                detail: "Added DAX measure".to_string(),
            }),
            Some(bm) if bm.expression_hash != am.expression_hash => {
                schema_drifts.push(SchemaDriftItem {
                    object_type: "measure".to_string(),
                    table_name: am.table_name.clone(),
                    name: am.name.clone(),
                    status: "modified".to_string(),
                    detail: "DAX expression changed".to_string(),
                });
            }
            _ => {}
        }
    }
    for (k, bm) in &before_m {
        if !after_m.contains_key(k) {
            schema_drifts.push(SchemaDriftItem {
                object_type: "measure".to_string(),
                table_name: bm.table_name.clone(),
                name: bm.name.clone(),
                status: "removed".to_string(),
                detail: "Removed DAX measure".to_string(),
            });
        }
    }

    ModelDriftDiff {
        before_id: before.id.clone(),
        after_id: after.id.clone(),
        model_name: after.model_name.clone(),
        before_captured_at: before.captured_at_utc.clone(),
        after_captured_at: after.captured_at_utc.clone(),
        before_size_bytes: before.total_size_bytes,
        after_size_bytes: after.total_size_bytes,
        size_delta_bytes: size_delta,
        size_delta_pct,
        bpa_score_delta,
        table_drifts,
        schema_drifts,
        storage_metrics_incomplete,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_memory_and_schema_drift_between_snapshots() {
        let s1 = ModelDriftSnapshot {
            id: "contoso_1".into(),
            model_name: "Contoso".into(),
            connection_name: "Prod".into(),
            captured_at_utc: "2026-12-01T00:00:00Z".into(),
            total_size_bytes: 10_000_000,
            table_count: 1,
            column_count: 1,
            measure_count: 1,
            relationship_count: 0,
            ri_violations: 0,
            bpa_health_score: Some(85),
            bpa_error_count: 0,
            bpa_warning_count: 2,
            storage_metrics_complete: true,
            tables: vec![SnapshotTableEntry {
                name: "FactSales".into(),
                rows: 100_000,
                total_bytes: 10_000_000,
                column_count: 1,
            }],
            columns: vec![SnapshotColumnEntry {
                table_name: "FactSales".into(),
                name: "Amount".into(),
                data_type: "Double".into(),
            }],
            measures: vec![SnapshotMeasureEntry {
                table_name: "FactSales".into(),
                name: "Revenue".into(),
                expression_hash: hash_expr("SUM(FactSales[Amount])"),
                expression: "SUM(FactSales[Amount])".into(),
            }],
        };

        let mut s2 = s1.clone();
        s2.id = "contoso_2".into();
        s2.total_size_bytes = 12_500_000;
        s2.bpa_health_score = Some(92);
        s2.tables[0].total_bytes = 12_500_000;
        s2.tables[0].rows = 125_000;
        s2.measures[0].expression = "SUMX(FactSales, FactSales[Amount])".into();
        s2.measures[0].expression_hash = hash_expr(&s2.measures[0].expression);

        let diff = diff_snapshots(&s1, &s2);
        assert_eq!(diff.size_delta_bytes, 2_500_000);
        assert!((diff.size_delta_pct - 25.0).abs() < 0.01);
        assert_eq!(diff.bpa_score_delta, Some(7));
        assert_eq!(diff.table_drifts.len(), 1);
        assert!(diff.schema_drifts.iter().any(|d| d.object_type == "measure" && d.status == "modified"));

        // M12: Incomplete storage capture suppresses bogus -100% memory drop delta
        let mut s_incomplete = s1.clone();
        s_incomplete.total_size_bytes = 0;
        s_incomplete.storage_metrics_complete = false;
        let diff_inc = diff_snapshots(&s1, &s_incomplete);
        assert!(diff_inc.storage_metrics_incomplete);
        assert_eq!(diff_inc.size_delta_bytes, 0);
        assert_eq!(diff_inc.size_delta_pct, 0.0);
    }
}
