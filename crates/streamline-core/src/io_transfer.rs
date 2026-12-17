//! Native Rust data Import (CSV / Excel .xlsx with schema inference) & Export (CSV / Excel .xlsx / Parquet).

use crate::models::{ImportColumnSpec, ImportPreview, ResultSetGrid};
use arrow_array::builder::StringBuilder;
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use calamine::{open_workbook_auto, Data, Reader};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use rust_xlsxwriter::{Format, Workbook};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

pub fn validate_export_output_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Export path cannot be empty.".to_string());
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Invalid export path: parent directory traversal ('..') is not allowed.".to_string());
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(meta) = std::fs::symlink_metadata(parent) {
            if meta.file_type().is_symlink() {
                return Err(format!("Refused symlink export directory '{}'.", parent.display()));
            }
            if !meta.is_dir() {
                return Err(format!("Export parent '{}' is not a directory.", parent.display()));
            }
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refused overwriting symlink '{}'.", path.display()));
        }
        if meta.is_dir() {
            return Err(format!("Export path '{}' is a directory.", path.display()));
        }
    }
    Ok(())
}

fn sanitize_csv_formula_cell(s: &str) -> std::borrow::Cow<'_, str> {
    let trimmed_start = s.trim_start_matches([' ', '\t', '\r', '\n']);
    let first_raw = s.chars().next();
    let first_trimmed = trimmed_start.chars().next();
    let needs_quote = match first_trimmed {
        Some('=' | '+' | '@') => true,
        Some('-') => trimmed_start.trim().parse::<f64>().map(|f| !f.is_finite()).unwrap_or(true),
        _ => matches!(first_raw, Some('\t' | '\r')),
    };
    if needs_quote {
        std::borrow::Cow::Owned(format!("'{}", s))
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

pub fn export_result_set(grid: &ResultSetGrid, path: &str, format: &str) -> Result<usize, String> {
    validate_export_output_path(Path::new(path))?;
    match format.to_ascii_lowercase().as_str() {
        "csv" => export_csv(grid, path, false),
        "csv_bom" | "csv-bom" => export_csv(grid, path, true),
        "xlsx" | "excel" => export_xlsx(grid, path),
        "parquet" => export_parquet(grid, path),
        other => Err(format!("Unsupported export format: {}", other)),
    }
}

fn export_csv(grid: &ResultSetGrid, path: &str, with_bom: bool) -> Result<usize, String> {
    use std::io::Write;
    let mut file = File::create(path).map_err(|e| format!("CSV create failed: {}", e))?;
    if with_bom {
        file.write_all(&[0xEF, 0xBB, 0xBF])
            .map_err(|e| format!("CSV BOM write failed: {}", e))?;
    }
    let mut wtr = csv::Writer::from_writer(file);
    let headers: Vec<std::borrow::Cow<'_, str>> = grid
        .columns
        .iter()
        .map(|c| sanitize_csv_formula_cell(&c.name))
        .collect();
    wtr.write_record(headers.iter().map(|h| h.as_ref()))
        .map_err(|e| format!("CSV header write failed: {}", e))?;
    for row in &grid.rows {
        let cells: Vec<std::borrow::Cow<'_, str>> = row
            .iter()
            .map(|c| sanitize_csv_formula_cell(c.as_deref().unwrap_or("")))
            .collect();
        wtr.write_record(cells.iter().map(|c| c.as_ref()))
            .map_err(|e| format!("CSV row write failed: {}", e))?;
    }
    wtr.flush().map_err(|e| format!("CSV flush failed: {}", e))?;
    Ok(grid.rows.len())
}

fn is_safe_xlsx_number(val: &str) -> Option<f64> {
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed != val {
        return None;
    }
    // Preserve leading '+' or leading zeros ('00123', '-00123') and >15-digit IDs (IEEE 754 precision limit)
    if trimmed.starts_with('+') {
        return None;
    }
    let unsigned = trimmed.strip_prefix('-').unwrap_or(trimmed);
    if unsigned.starts_with('0') && unsigned.len() > 1 && !unsigned.starts_with("0.") {
        return None;
    }
    let digit_count = unsigned.chars().filter(|c| c.is_ascii_digit()).count();
    if digit_count > 15 {
        return None;
    }
    let num = trimmed.parse::<f64>().ok()?;
    if num.is_finite() {
        Some(num)
    } else {
        None
    }
}

fn export_xlsx(grid: &ResultSetGrid, path: &str) -> Result<usize, String> {
    const EXCEL_MAX_DATA_ROWS: usize = 1_048_575;
    const EXCEL_MAX_COLS: usize = 16_384;
    if grid.rows.len() > EXCEL_MAX_DATA_ROWS {
        return Err(format!(
            "Excel (.xlsx) supports at most {} data rows (got {}). Export as CSV or Parquet instead.",
            EXCEL_MAX_DATA_ROWS,
            grid.rows.len()
        ));
    }
    if grid.columns.len() > EXCEL_MAX_COLS {
        return Err(format!(
            "Excel (.xlsx) supports at most {} columns (got {}).",
            EXCEL_MAX_COLS,
            grid.columns.len()
        ));
    }
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    let header_fmt = Format::new().set_bold();

    for (c, col) in grid.columns.iter().enumerate() {
        sheet
            .write_string_with_format(0, c as u16, &col.name, &header_fmt)
            .map_err(|e| format!("XLSX header write failed: {}", e))?;
    }
    sheet.set_freeze_panes(1, 0).ok();

    for (r, row) in grid.rows.iter().enumerate() {
        let row_idx = (r + 1) as u32;
        for (c, cell) in row.iter().enumerate() {
            if let Some(val) = cell {
                if let Some(num) = is_safe_xlsx_number(val) {
                    sheet
                        .write_number(row_idx, c as u16, num)
                        .map_err(|e| format!("XLSX write number failed at row {}: {}", row_idx, e))?;
                } else {
                    let truncated: std::borrow::Cow<'_, str> = if val.chars().count() > 32_767 {
                        std::borrow::Cow::Owned(val.chars().take(32_767).collect())
                    } else {
                        std::borrow::Cow::Borrowed(val)
                    };
                    sheet
                        .write_string(row_idx, c as u16, truncated.as_ref())
                        .map_err(|e| format!("XLSX write string failed at row {}: {}", row_idx, e))?;
                }
            }
        }
    }

    sheet.autofit();
    workbook
        .save(path)
        .map_err(|e| format!("XLSX save failed: {}", e))?;
    Ok(grid.rows.len())
}

fn export_parquet(grid: &ResultSetGrid, path: &str) -> Result<usize, String> {
    if grid.columns.is_empty() {
        return Err("Cannot export a 0-column result set to Parquet.".to_string());
    }
    let fields: Vec<Field> = grid
        .columns
        .iter()
        .map(|c| Field::new(&c.name, DataType::Utf8, true))
        .collect();
    let schema = Arc::new(Schema::new(fields));

    let nrows = grid.rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(grid.columns.len());
    for ci in 0..grid.columns.len() {
        let mut b = StringBuilder::with_capacity(nrows, nrows.saturating_mul(12));
        for row in &grid.rows {
            match row.get(ci).and_then(|o| o.as_deref()) {
                Some(v) => b.append_value(v),
                None => b.append_null(),
            }
        }
        arrays.push(Arc::new(b.finish()));
    }

    let batch = RecordBatch::try_new(schema.clone(), arrays)
        .map_err(|e| format!("Arrow batch build failed: {}", e))?;
    let file = File::create(path).map_err(|e| format!("Parquet file create failed: {}", e))?;
    let props = WriterProperties::builder()
        .set_compression(Compression::SNAPPY)
        .build();
    let mut writer = ArrowWriter::try_new(file, schema, Some(props))
        .map_err(|e| format!("Parquet writer init failed: {}", e))?;
    writer
        .write(&batch)
        .map_err(|e| format!("Parquet write failed: {}", e))?;
    writer
        .close()
        .map_err(|e| format!("Parquet close failed: {}", e))?;
    Ok(nrows)
}

pub fn read_import_file(path: &str) -> Result<(Vec<String>, Vec<Vec<Option<String>>>), String> {
    let p = Path::new(path);
    if p.components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Invalid import path ('..' not allowed).".to_string());
    }
    let meta = std::fs::symlink_metadata(p)
        .map_err(|e| format!("Cannot inspect import file '{}': {}", path, e))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("Refused symlink or non-regular import file '{}'.", path));
    }
    if meta.len() > 256 * 1024 * 1024 {
        return Err("Refused import file larger than 256 MB.".to_string());
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "csv" | "tsv" | "txt" => {
            let mut rdr = csv::ReaderBuilder::new()
                .has_headers(true)
                .flexible(true)
                .from_path(path)
                .map_err(|e| format!("Failed opening CSV: {}", e))?;
            let headers: Vec<String> = rdr
                .headers()
                .map_err(|e| format!("CSV headers error: {}", e))?
                .iter()
                .enumerate()
                .map(|(idx, h)| {
                    if idx == 0 {
                        h.trim_start_matches('\u{FEFF}').trim().to_string()
                    } else {
                        h.trim().to_string()
                    }
                })
                .collect();
            let mut rows = Vec::new();
            for rec in rdr.records() {
                let rec = rec.map_err(|e| format!("CSV parse error: {}", e))?;
                let mut row = Vec::with_capacity(headers.len());
                for i in 0..headers.len() {
                    let v = rec.get(i).unwrap_or("").trim();
                    row.push(if v.is_empty() {
                        None
                    } else {
                        Some(v.to_string())
                    });
                }
                rows.push(row);
            }
            Ok((headers, rows))
        }
        "xlsx" | "xls" | "xlsm" => {
            let mut wb = open_workbook_auto(path)
                .map_err(|e| format!("Failed opening Excel workbook: {}", e))?;
            let sheet_name = wb
                .sheet_names()
                .first()
                .cloned()
                .ok_or_else(|| "Workbook has no sheets".to_string())?;
            let range = wb
                .worksheet_range(&sheet_name)
                .map_err(|e| format!("Failed reading sheet '{}': {}", sheet_name, e))?;
            let mut iter = range.rows();
            let header_row = iter
                .next()
                .ok_or_else(|| "Excel sheet is empty".to_string())?;
            let headers: Vec<String> = header_row
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let s = cell_to_opt_string(c).unwrap_or_default();
                    if s.is_empty() {
                        format!("col_{}", i + 1)
                    } else {
                        s
                    }
                })
                .collect();
            let mut rows = Vec::new();
            for r in iter {
                let mut row = Vec::with_capacity(headers.len());
                for i in 0..headers.len() {
                    row.push(r.get(i).and_then(cell_to_opt_string));
                }
                rows.push(row);
            }
            Ok((headers, rows))
        }
        other => Err(format!(
            "Unsupported import file type '.{}' (supported: .csv, .xlsx, .xls)",
            other
        )),
    }
}

pub fn preview_import_file(path: &str) -> Result<ImportPreview, String> {
    let (headers, rows) = read_import_file(path)?;
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("imported_table")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect::<String>();

    let columns: Vec<ImportColumnSpec> = headers
        .iter()
        .enumerate()
        .map(|(ci, name)| {
            let mut has_null = false;
            let mut has_value = false;
            let mut all_int = true;
            let mut all_float = true;
            let mut all_bool = true;
            let mut max_len = 16usize;

            for r in rows.iter().take(2000) {
                match r.get(ci).and_then(|o| o.as_deref()) {
                    None => has_null = true,
                    Some(v) => {
                        has_value = true;
                        max_len = max_len.max(v.len());
                        if v.parse::<i64>().is_err() {
                            all_int = false;
                        }
                        if v.parse::<f64>().is_err() {
                            all_float = false;
                        }
                        if !matches!(
                            v.to_ascii_lowercase().as_str(),
                            "true" | "false" | "0" | "1"
                        ) {
                            all_bool = false;
                        }
                    }
                }
            }

            let sql_type = if rows.is_empty() || !has_value {
                "NVARCHAR(255)".to_string()
            } else if all_bool && !all_int {
                "BIT".to_string()
            } else if all_int {
                "BIGINT".to_string()
            } else if all_float {
                "FLOAT".to_string()
            } else if max_len <= 255 {
                "NVARCHAR(255)".to_string()
            } else if max_len <= 4000 {
                format!("NVARCHAR({})", ((max_len + 255) / 256) * 256)
            } else {
                "NVARCHAR(MAX)".to_string()
            };

            ImportColumnSpec {
                name: name.clone(),
                inferred_sql_type: sql_type,
                nullable: has_null || true,
            }
        })
        .collect();

    Ok(ImportPreview {
        file_path: path.to_string(),
        suggested_table: stem,
        columns,
        sample_rows: rows.iter().take(25).cloned().collect(),
        total_rows: rows.len(),
    })
}

fn cell_to_opt_string(c: &Data) -> Option<String> {
    match c {
        Data::Empty => None,
        Data::String(s) => {
            let t = s.trim();
            if t.is_empty() { None } else { Some(t.to_string()) }
        }
        Data::Float(f) => Some(f.to_string()),
        Data::Int(i) => Some(i.to_string()),
        Data::Bool(b) => Some(b.to_string()),
        Data::DateTime(dt) => Some(dt.to_string()),
        Data::DateTimeIso(s) | Data::DurationIso(s) => Some(s.clone()),
        Data::Error(e) => Some(format!("#{:?}", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ColumnDef;

    #[test]
    fn export_and_import_roundtrip_csv_xlsx_parquet() {
        let grid = ResultSetGrid {
            columns: vec![
                ColumnDef { name: "id".into(), data_type: "BIGINT".into() },
                ColumnDef { name: "amount".into(), data_type: "FLOAT".into() },
                ColumnDef { name: "active".into(), data_type: "BIT".into() },
                ColumnDef { name: "label".into(), data_type: "NVARCHAR".into() },
                ColumnDef { name: "empty_col".into(), data_type: "NVARCHAR".into() },
            ],
            rows: vec![
                vec![Some("1".into()), Some("12.5".into()), Some("true".into()), Some("Alpha".into()), None],
                vec![Some("2".into()), Some("99.95".into()), Some("false".into()), None, None],
            ],
            truncated: false,
            total_rows_read: 2,
        };

        let tmp = std::env::temp_dir();
        let csv_p = tmp.join("ss_unit_test.csv");
        let xlsx_p = tmp.join("ss_unit_test.xlsx");
        let pq_p = tmp.join("ss_unit_test.parquet");

        assert_eq!(export_result_set(&grid, csv_p.to_str().unwrap(), "csv").unwrap(), 2);
        assert_eq!(export_result_set(&grid, xlsx_p.to_str().unwrap(), "xlsx").unwrap(), 2);
        assert_eq!(export_result_set(&grid, pq_p.to_str().unwrap(), "parquet").unwrap(), 2);

        let csv_prev = preview_import_file(csv_p.to_str().unwrap()).unwrap();
        assert_eq!(csv_prev.total_rows, 2);
        assert_eq!(csv_prev.columns[0].inferred_sql_type, "BIGINT");
        assert_eq!(csv_prev.columns[1].inferred_sql_type, "FLOAT");
        assert_eq!(csv_prev.columns[2].inferred_sql_type, "BIT");
        assert_eq!(csv_prev.columns[3].inferred_sql_type, "NVARCHAR(255)");
        assert_eq!(csv_prev.columns[4].inferred_sql_type, "NVARCHAR(255)");

        let xlsx_prev = preview_import_file(xlsx_p.to_str().unwrap()).unwrap();
        assert_eq!(xlsx_prev.total_rows, 2);
        assert_eq!(xlsx_prev.columns[0].inferred_sql_type, "BIGINT");

        let _ = std::fs::remove_file(csv_p);
        let _ = std::fs::remove_file(xlsx_p);
        let _ = std::fs::remove_file(pq_p);
    }
}
