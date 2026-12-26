//! Pure-Rust Offline PBIP / TMDL Folder Scanner (`--tmdl`).
//!
//! Parses local Git Power BI Project (`*.SemanticModel/definition/*.tmdl`) files completely
//! offline into `ModelSchema` + synthetic `VertiPaqReport`, enabling Best Practice Analyzer
//! (BPA), Measure Dependency & Blast-Radius Graph, and DAX Formatting in CI/CD PR gates
//! without needing an active Power BI / Fabric connection.

use crate::dmv::map_summarize_by;
use crate::models::{
    ModelCalculationGroup, ModelCalculationItem, ModelColumn, ModelMeasure, ModelPartition,
    ModelRelationship, ModelSchema, ModelTable, VertiPaqColumnMetric, VertiPaqRelationshipMetric,
    VertiPaqReport, VertiPaqSummary, VertiPaqTableMetric,
};
use crate::safety::validate_tmdl_input_path;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_TMDL_FILES: usize = 1024;
const MAX_VISITED_ENTRIES: usize = 20_000;
const MAX_VISITED_DIRS: usize = 2_000;
const MAX_SINGLE_TMDL_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_TMDL_BYTES: u64 = 64 * 1024 * 1024;

/// Load a local PBIP / `.SemanticModel` / `definition` folder (or single `.tmdl` file) offline.
pub fn load_tmdl_folder(path: &Path) -> Result<(ModelSchema, VertiPaqReport), String> {
    validate_tmdl_input_path(path)?;
    let started = Instant::now();

    let def_root = resolve_definition_root(path)?;
    let model_name = infer_model_name(path, &def_root);

    let mut tmdl_files: Vec<PathBuf> = Vec::new();
    let mut total_bytes: u64 = 0;

    if def_root.is_file() {
        let meta = std::fs::symlink_metadata(&def_root)
            .map_err(|e| format!("Cannot read TMDL file: {}", e))?;
        if meta.file_type().is_symlink() {
            return Err("Refused symlink TMDL file.".to_string());
        }
        if meta.len() > MAX_SINGLE_TMDL_BYTES {
            return Err("Refused TMDL file larger than 16 MB.".to_string());
        }
        tmdl_files.push(def_root.clone());
    } else {
        let mut visited_entries = 0usize;
        let mut visited_dirs = 0usize;
        collect_tmdl_files(
            &def_root,
            0,
            &mut tmdl_files,
            &mut total_bytes,
            &mut visited_entries,
            &mut visited_dirs,
        )?;
    }

    if tmdl_files.is_empty() {
        return Err(format!(
            "No .tmdl files found under '{}'. Point to a .SemanticModel folder, definition/ directory, or .tmdl file.",
            path.display()
        ));
    }
    tmdl_files.sort();

    let mut schema = ModelSchema {
        database_name: model_name,
        tables: Vec::new(),
        columns: Vec::new(),
        measures: Vec::new(),
        relationships: Vec::new(),
        partitions: Vec::new(),
        calculation_groups: Vec::new(),
    };

    for file in &tmdl_files {
        let raw = read_tmdl_file_bounded(file)?;
        let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        let fname = file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let in_tables_dir = file
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(|n| n.eq_ignore_ascii_case("tables"))
            .unwrap_or(false);
        if !in_tables_dir && fname == "relationships.tmdl" {
            parse_relationships_tmdl(text, &mut schema.relationships);
        } else if !in_tables_dir && (fname == "model.tmdl" || fname == "database.tmdl") {
            if let Some(mname) = parse_model_name_from_tmdl(text) {
                if !mname.is_empty() && !mname.eq_ignore_ascii_case("Model") {
                    schema.database_name = mname;
                }
            }
        } else {
            parse_table_or_generic_tmdl(text, &mut schema);
        }
    }

    // Deduplicate & sort deterministically
    schema.tables.sort_by_key(|t| t.name.to_ascii_lowercase());
    schema.columns.sort_by(|a, b| {
        a.table_name
            .to_ascii_lowercase()
            .cmp(&b.table_name.to_ascii_lowercase())
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    schema.measures.sort_by(|a, b| {
        a.table_name
            .to_ascii_lowercase()
            .cmp(&b.table_name.to_ascii_lowercase())
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    let report = synthesize_offline_vertipaq(&schema, started.elapsed().as_millis() as u64);
    Ok((schema, report))
}

fn resolve_definition_root(path: &Path) -> Result<PathBuf, String> {
    if path.is_file() {
        if path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case("pbip"))
            .unwrap_or(false)
        {
            if let Some(parent) = path.parent() {
                if let Some(sm) = find_semantic_model_dir(parent) {
                    return Ok(sm);
                }
            }
            return Err(format!(
                "No sibling .SemanticModel or .Dataset folder found next to '{}'.",
                path.display()
            ));
        }
        return Ok(path.to_path_buf());
    }
    let def_child = path.join("definition");
    if def_child.is_dir() {
        let meta = std::fs::symlink_metadata(&def_child)
            .map_err(|e| format!("Cannot inspect definition/: {}", e))?;
        if meta.file_type().is_symlink() {
            return Err("Refused symlink 'definition' directory inside TMDL project.".to_string());
        }
        return Ok(def_child);
    }
    if let Some(sm) = find_semantic_model_dir(path) {
        return Ok(sm);
    }
    Ok(path.to_path_buf())
}

fn find_semantic_model_dir(parent: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(parent).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.ends_with(".SemanticModel") || name.ends_with(".Dataset") {
            let def = p.join("definition");
            if def.is_dir() {
                if let Ok(dm) = std::fs::symlink_metadata(&def) {
                    if !dm.file_type().is_symlink() {
                        return Some(def);
                    }
                }
            }
            return Some(p);
        }
    }
    None
}

fn infer_model_name(orig: &Path, resolved: &Path) -> String {
    let mut cur = Some(resolved);
    while let Some(p) = cur {
        if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
            if let Some(stripped) = name
                .strip_suffix(".SemanticModel")
                .or_else(|| name.strip_suffix(".Dataset"))
            {
                if !stripped.is_empty() {
                    return stripped.to_string();
                }
            }
        }
        cur = p.parent();
    }
    orig.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("TMDL Model")
        .to_string()
}

fn read_tmdl_file_bounded(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let lmeta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Failed inspecting '{}': {}", path.display(), e))?;
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(format!("Refused symlink or non-regular file '{}'.", path.display()));
    }
    let file = std::fs::File::open(path)
        .map_err(|e| format!("Failed opening '{}': {}", path.display(), e))?;
    let fmeta = file
        .metadata()
        .map_err(|e| format!("Failed reading metadata for '{}': {}", path.display(), e))?;
    if !fmeta.is_file() {
        return Err(format!("Refused non-regular file '{}'.", path.display()));
    }
    let mut buf = Vec::new();
    file.take(MAX_SINGLE_TMDL_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading '{}': {}", path.display(), e))?;
    if buf.len() as u64 > MAX_SINGLE_TMDL_BYTES {
        return Err(format!(
            "Refused .tmdl file '{}' exceeding 16 MB limit.",
            path.display()
        ));
    }
    String::from_utf8(buf)
        .map_err(|e| format!("File '{}' is not valid UTF-8: {}", path.display(), e))
}

fn collect_tmdl_files(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    total_bytes: &mut u64,
    visited_entries: &mut usize,
    visited_dirs: &mut usize,
) -> Result<(), String> {
    if depth > 6 {
        return Ok(());
    }
    *visited_dirs += 1;
    if *visited_dirs > MAX_VISITED_DIRS {
        return Err(format!(
            "Aborted TMDL scan after visiting {} directories. Point directly to a .SemanticModel or definition/ folder.",
            MAX_VISITED_DIRS
        ));
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("Failed reading directory '{}': {}", dir.display(), e))?;
    for entry in entries.flatten() {
        *visited_entries += 1;
        if *visited_entries > MAX_VISITED_ENTRIES {
            return Err(format!(
                "Aborted TMDL scan after inspecting {} entries. Point directly to a .SemanticModel or definition/ folder.",
                MAX_VISITED_ENTRIES
            ));
        }
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue; // Never follow symlinks inside TMDL folders
        }
        if meta.is_dir() {
            let dname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if dname.starts_with('.') || dname.eq_ignore_ascii_case("node_modules") {
                continue;
            }
            collect_tmdl_files(&p, depth + 1, out, total_bytes, visited_entries, visited_dirs)?;
        } else if meta.is_file()
            && p.extension()
                .and_then(|s| s.to_str())
                .map(|e| e.eq_ignore_ascii_case("tmdl"))
                .unwrap_or(false)
        {
            if out.len() >= MAX_TMDL_FILES {
                return Err(format!(
                    "Refused TMDL folder with more than {} .tmdl files.",
                    MAX_TMDL_FILES
                ));
            }
            if meta.len() > MAX_SINGLE_TMDL_BYTES {
                return Err(format!(
                    "Refused .tmdl file '{}' exceeding 16 MB limit.",
                    p.display()
                ));
            }
            *total_bytes = total_bytes.saturating_add(meta.len());
            if *total_bytes > MAX_TOTAL_TMDL_BYTES {
                return Err("Refused TMDL folder exceeding 64 MB total .tmdl size.".to_string());
            }
            out.push(p);
        }
    }
    Ok(())
}

fn indent_level(line: &str) -> usize {
    let mut n = 0usize;
    for ch in line.chars() {
        match ch {
            '\t' => n += 4,
            ' ' => n += 1,
            _ => break,
        }
    }
    n
}

fn unquote_tmdl_name(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        return t[1..t.len() - 1].replace("''", "'");
    }
    t.to_string()
}

fn parse_model_name_from_tmdl(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("model ") {
            return Some(unquote_tmdl_name(rest));
        }
        if let Some(rest) = trimmed.strip_prefix("database ") {
            return Some(unquote_tmdl_name(rest));
        }
    }
    None
}

fn parse_relationships_tmdl(text: &str, out: &mut Vec<ModelRelationship>) {
    let lines: Vec<&str> = text.lines().collect();
    let mut cur: Option<ModelRelationship> = None;

    for raw_line in lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("///") || trimmed.starts_with("//") {
            continue;
        }
        let ind = indent_level(raw_line);
        if ind == 0 {
            if let Some(rest) = trimmed.strip_prefix("relationship ") {
                if let Some(prev) = cur.take() {
                    if !prev.from_table.is_empty() && !prev.to_table.is_empty() {
                        out.push(prev);
                    }
                }
                let rname = unquote_tmdl_name(rest);
                cur = Some(ModelRelationship {
                    id: rname.clone(),
                    name: rname,
                    from_table: String::new(),
                    from_column: String::new(),
                    to_table: String::new(),
                    to_column: String::new(),
                    is_active: true,
                    cross_filtering: "SingleDirection".to_string(),
                    from_cardinality: "Many".to_string(),
                    to_cardinality: "One".to_string(),
                });
            }
            continue;
        }
        if let Some(ref mut rel) = cur {
            if let Some((k, v)) = split_kv(trimmed) {
                match k.to_ascii_lowercase().as_str() {
                    "fromcolumn" => {
                        let (t, c) = split_table_dot_col(v);
                        rel.from_table = t;
                        rel.from_column = c;
                    }
                    "tocolumn" => {
                        let (t, c) = split_table_dot_col(v);
                        rel.to_table = t;
                        rel.to_column = c;
                    }
                    "isactive" => rel.is_active = !v.eq_ignore_ascii_case("false"),
                    "crossfilteringbehavior" => {
                        rel.cross_filtering = match v.to_ascii_lowercase().as_str() {
                            "bothdirections" | "both" => "BothDirections".to_string(),
                            "onedirection" | "singledirection" | "single" => {
                                "SingleDirection".to_string()
                            }
                            other => other.to_string(),
                        };
                    }
                    "fromcardinality" => rel.from_cardinality = normalize_card(v),
                    "tocardinality" => rel.to_cardinality = normalize_card(v),
                    _ => {}
                }
            } else if trimmed.eq_ignore_ascii_case("isActive: false") {
                rel.is_active = false;
            }
        }
    }
    if let Some(prev) = cur {
        if !prev.from_table.is_empty() && !prev.to_table.is_empty() {
            out.push(prev);
        }
    }
}

fn normalize_card(v: &str) -> String {
    match v.trim().to_ascii_lowercase().as_str() {
        "one" | "1" => "One".to_string(),
        "many" | "2" => "Many".to_string(),
        other => other.to_string(),
    }
}

fn split_table_dot_col(raw: &str) -> (String, String) {
    let t = raw.trim();
    if t.starts_with('\'') {
        let bytes = t.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                i += 1;
                break;
            }
            i += 1;
        }
        let tbl = unquote_tmdl_name(&t[..i]);
        let rest = t[i..].trim().strip_prefix('.').unwrap_or("");
        return (tbl, unquote_tmdl_name(rest));
    }
    if let Some((a, b)) = t.split_once('.') {
        (unquote_tmdl_name(a), unquote_tmdl_name(b))
    } else {
        (unquote_tmdl_name(t), String::new())
    }
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split_once(':')?;
    Some((k.trim(), v.trim()))
}

enum BlockKind {
    Table,
    Column(usize),
    Measure(usize),
    Partition(usize),
    CalcGroup(usize),
    CalcItem(usize, usize),
    Other,
}

pub(crate) fn parse_table_or_generic_tmdl(text: &str, schema: &mut ModelSchema) {
    let lines: Vec<&str> = text.lines().collect();
    let len = lines.len();
    let mut i = 0usize;
    let mut pending_doc: Vec<String> = Vec::new();
    let mut current_table_idx: Option<usize> = None;
    let mut current_block = BlockKind::Other;
    let mut block_indent: usize = 0;

    while i < len {
        let raw_line = lines[i];
        let trimmed = raw_line.trim();
        let ind = indent_level(raw_line);

        if trimmed.is_empty() {
            i += 1;
            continue;
        }
        if let Some(doc) = trimmed.strip_prefix("///") {
            pending_doc.push(doc.trim().to_string());
            i += 1;
            continue;
        }
        if trimmed.starts_with("//") {
            i += 1;
            continue;
        }

        // Top-level `table <Name>` (supports calculated tables `table 'Calendar' = CALENDARAUTO()`)
        if ind == 0 {
            if let Some(rest) = trimmed.strip_prefix("table ") {
                let (name_raw, expr_inline) = split_decl_and_expr(rest);
                let tname = unquote_tmdl_name(name_raw);
                let tid = format!("tmdl_t_{}", schema.tables.len());
                let desc = pending_doc.join("\n");
                pending_doc.clear();
                let next_i = if let Some(first) = expr_inline {
                    let (_, ni) = read_tmdl_expression(first, &lines, i + 1, 0);
                    ni
                } else {
                    i + 1
                };
                schema.tables.push(ModelTable {
                    id: tid,
                    name: tname,
                    description: desc,
                    is_hidden: false,
                    data_category: String::new(),
                    is_private: false,
                });
                current_table_idx = Some(schema.tables.len() - 1);
                current_block = BlockKind::Table;
                block_indent = 0;
                i = next_i;
                continue;
            }
            if trimmed.starts_with("relationship ") {
                parse_relationships_tmdl(&lines[i..].join("\n"), &mut schema.relationships);
                break;
            }
            pending_doc.clear();
            i += 1;
            continue;
        }

        let Some(tidx) = current_table_idx else {
            pending_doc.clear();
            i += 1;
            continue;
        };

        // Detect nested member declarations inside a table (column, measure, partition, calculationGroup, calculationItem)
        if let Some(rest) = trimmed.strip_prefix("column ") {
            let desc = pending_doc.join("\n");
            pending_doc.clear();
            let (name_raw, expr_inline) = split_decl_and_expr(rest);
            let cname = unquote_tmdl_name(name_raw);
            let is_calc = expr_inline.is_some();
            let (expr, next_i) = if let Some(first) = expr_inline {
                read_tmdl_expression(first, &lines, i + 1, ind)
            } else {
                (String::new(), i + 1)
            };
            let tname = schema.tables[tidx].name.clone();
            let tid = schema.tables[tidx].id.clone();
            schema.columns.push(ModelColumn {
                id: format!("tmdl_c_{}", schema.columns.len()),
                table_id: tid,
                table_name: tname,
                name: cname,
                data_type: "variant".to_string(),
                column_type: if is_calc { "Calculated" } else { "Data" }.to_string(),
                expression: expr,
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                is_key: false,
                is_available_in_mdx: true,
                summarize_by: String::new(),
                description: desc,
            });
            current_block = BlockKind::Column(schema.columns.len() - 1);
            block_indent = ind;
            i = next_i;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("measure ") {
            let desc = pending_doc.join("\n");
            pending_doc.clear();
            let (name_raw, expr_inline) = split_decl_and_expr(rest);
            let mname = unquote_tmdl_name(name_raw);
            let (expr, next_i) = if let Some(first) = expr_inline {
                read_tmdl_expression(first, &lines, i + 1, ind)
            } else {
                (String::new(), i + 1)
            };
            let tname = schema.tables[tidx].name.clone();
            let tid = schema.tables[tidx].id.clone();
            schema.measures.push(ModelMeasure {
                id: format!("tmdl_m_{}", schema.measures.len()),
                table_id: tid,
                table_name: tname,
                name: mname,
                expression: expr,
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: desc,
            });
            current_block = BlockKind::Measure(schema.measures.len() - 1);
            block_indent = ind;
            i = next_i;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("partition ") {
            pending_doc.clear();
            let (name_raw, part_type) = split_decl_and_expr(rest);
            let pname = unquote_tmdl_name(name_raw);
            let tname = schema.tables[tidx].name.clone();
            let init_mode = match part_type.map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("entity") => "DirectLake".to_string(),
                Some("calculated") => "Calculated".to_string(),
                _ => "Import".to_string(),
            };
            schema.partitions.push(ModelPartition {
                id: format!("tmdl_p_{}", schema.partitions.len()),
                table_name: tname,
                name: pname,
                mode: init_mode,
                state: "Ready".to_string(),
                query_definition: String::new(),
            });
            current_block = BlockKind::Partition(schema.partitions.len() - 1);
            block_indent = ind;
            i += 1;
            continue;
        }

        // Partition M / DAX `source = ...` block inside a partition
        if let BlockKind::Partition(pi) = current_block {
            if let Some(after_source) = trimmed.strip_prefix("source") {
                let after_trim = after_source.trim_start();
                if let Some(after_eq) = after_trim.strip_prefix('=') {
                    let (expr, next_i) =
                        read_tmdl_expression(after_eq.trim(), &lines, i + 1, ind);
                    if !expr.is_empty() {
                        if !schema.partitions[pi].query_definition.is_empty() {
                            schema.partitions[pi].query_definition.push('\n');
                        }
                        schema.partitions[pi].query_definition.push_str(&expr);
                    }
                    i = next_i;
                    continue;
                }
            }
        }

        if trimmed == "calculationGroup" || trimmed.starts_with("calculationGroup ") {
            pending_doc.clear();
            let tname = schema.tables[tidx].name.clone();
            schema.calculation_groups.push(ModelCalculationGroup {
                table_name: tname,
                precedence: 0,
                items: Vec::new(),
            });
            current_block = BlockKind::CalcGroup(schema.calculation_groups.len() - 1);
            block_indent = ind;
            i += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("calculationItem ") {
            pending_doc.clear();
            let (name_raw, expr_inline) = split_decl_and_expr(rest);
            let iname = unquote_tmdl_name(name_raw);
            let (expr, next_i) = if let Some(first) = expr_inline {
                read_tmdl_expression(first, &lines, i + 1, ind)
            } else {
                (String::new(), i + 1)
            };
            if let Some(cg_idx) = match current_block {
                BlockKind::CalcGroup(idx) | BlockKind::CalcItem(idx, _) => Some(idx),
                _ => schema.calculation_groups.len().checked_sub(1),
            } {
                let ord = schema.calculation_groups[cg_idx].items.len() as i64;
                schema.calculation_groups[cg_idx]
                    .items
                    .push(ModelCalculationItem {
                        name: iname,
                        ordinal: ord,
                        expression: expr,
                        format_string_expression: String::new(),
                    });
                let item_idx = schema.calculation_groups[cg_idx].items.len() - 1;
                current_block = BlockKind::CalcItem(cg_idx, item_idx);
                block_indent = ind;
            }
            i = next_i;
            continue;
        }

        // If indentation returns to table-property level, switch block back to Table
        if ind <= block_indent && !matches!(current_block, BlockKind::Table) {
            current_block = BlockKind::Table;
            block_indent = 0;
        }

        // Apply properties to current block
        pending_doc.clear();
        apply_tmdl_property(trimmed, tidx, &current_block, schema);
        i += 1;
    }
}

fn split_decl_and_expr(rest: &str) -> (&str, Option<&str>) {
    // Find `=` outside single-quoted identifier
    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut in_sq = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if in_sq && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_sq = !in_sq;
        } else if !in_sq && bytes[i] == b'=' {
            return (rest[..i].trim(), Some(rest[i + 1..].trim()));
        }
        i += 1;
    }
    (rest.trim(), None)
}

fn read_tmdl_expression(
    first_after_eq: &str,
    lines: &[&str],
    start_idx: usize,
    decl_indent: usize,
) -> (String, usize) {
    // Triple-backtick fenced TMDL expression on the same line after `=`
    if let Some(after_open) = first_after_eq.strip_prefix("```") {
        // Single-line fenced expression: ```SUM(T[A])```
        if let Some(end_pos) = after_open.find("```") {
            return (after_open[..end_pos].trim().to_string(), start_idx);
        }
        let mut body = Vec::new();
        if !after_open.trim().is_empty() {
            body.push(after_open.trim_end());
        }
        let mut idx = start_idx;
        while idx < lines.len() {
            if lines[idx].trim().starts_with("```") {
                idx += 1;
                break;
            }
            body.push(lines[idx].trim_end());
            idx += 1;
        }
        return (body.join("\n").trim().to_string(), idx);
    }

    // Inline single-line expression (e.g. `measure Revenue = SUM('Sales'[Amount])`)
    if !first_after_eq.is_empty() {
        return (first_after_eq.to_string(), start_idx);
    }

    // Peek past blank lines for next-line triple-backtick fenced block (`measure X =\n\t\t```\n...\n\t\t````)
    let mut peek = start_idx;
    while peek < lines.len() && lines[peek].trim().is_empty() {
        peek += 1;
    }
    if peek < lines.len() {
        let pt = lines[peek].trim();
        if let Some(after_open) = pt.strip_prefix("```") {
            if let Some(end_pos) = after_open.find("```") {
                return (after_open[..end_pos].trim().to_string(), peek + 1);
            }
            let mut body = Vec::new();
            if !after_open.trim().is_empty() {
                body.push(after_open.trim_end());
            }
            let mut idx = peek + 1;
            while idx < lines.len() {
                if lines[idx].trim().starts_with("```") {
                    idx += 1;
                    break;
                }
                body.push(lines[idx].trim_end());
                idx += 1;
            }
            return (body.join("\n").trim().to_string(), idx);
        }
    }

    // Indented multi-line expression immediately below `=` until indentation drops to property level
    let mut body = Vec::new();
    let mut idx = start_idx;
    let mut expr_min_indent: Option<usize> = None;
    while idx < lines.len() {
        let line = lines[idx];
        let t = line.trim();
        if t.is_empty() {
            body.push("");
            idx += 1;
            continue;
        }
        let ind = indent_level(line);
        if ind <= decl_indent {
            break;
        }
        // Stop if indentation drops below the expression body's indentation (e.g. calculated table
        // body at `\t\t` followed by `\tcolumn Date`)
        if let Some(m) = expr_min_indent {
            if ind < m {
                break;
            }
        }
        // Stop on TMDL property or sibling member lines at or shallower than the expression body's indent
        if is_tmdl_member_property(t) || is_tmdl_block_header(t) {
            if expr_min_indent.map(|m| ind <= m).unwrap_or(true) {
                break;
            }
        }
        if expr_min_indent.is_none() {
            expr_min_indent = Some(ind);
        }
        body.push(t);
        idx += 1;
    }
    (body.join("\n").trim().to_string(), idx)
}

fn is_tmdl_block_header(trimmed: &str) -> bool {
    trimmed.starts_with("column ")
        || trimmed.starts_with("measure ")
        || trimmed.starts_with("partition ")
        || trimmed.starts_with("hierarchy ")
        || trimmed.starts_with("calculationGroup")
        || trimmed.starts_with("calculationItem ")
}

fn is_tmdl_member_property(trimmed: &str) -> bool {
    const PROPS: &[&str] = &[
        "formatString:",
        "displayFolder:",
        "lineageTag:",
        "dataType:",
        "summarizeBy:",
        "sourceColumn:",
        "sortByColumn:",
        "dataCategory:",
        "annotation ",
        "isHidden",
        "isKey",
        "isAvailableInMdx:",
        "changedProperty ",
    ];
    PROPS.iter().any(|p| trimmed.starts_with(p))
}

fn apply_tmdl_property(
    trimmed: &str,
    tidx: usize,
    block: &BlockKind,
    schema: &mut ModelSchema,
) {
    // Boolean flag shorthand in TMDL (e.g. bare `isHidden`, `isKey`, `isPrivate`)
    if trimmed.eq_ignore_ascii_case("isHidden") {
        match *block {
            BlockKind::Table => schema.tables[tidx].is_hidden = true,
            BlockKind::Column(ci) => schema.columns[ci].is_hidden = true,
            BlockKind::Measure(mi) => schema.measures[mi].is_hidden = true,
            _ => {}
        }
        return;
    }
    if trimmed.eq_ignore_ascii_case("isPrivate") {
        if matches!(block, BlockKind::Table) {
            schema.tables[tidx].is_private = true;
        }
        return;
    }
    if trimmed.eq_ignore_ascii_case("isKey") {
        if let BlockKind::Column(ci) = *block {
            schema.columns[ci].is_key = true;
        }
        return;
    }

    let Some((k, v)) = split_kv(trimmed) else {
        return;
    };
    let key_low = k.to_ascii_lowercase();
    match *block {
        BlockKind::Table => match key_low.as_str() {
            "ishidden" => schema.tables[tidx].is_hidden = v.eq_ignore_ascii_case("true"),
            "isprivate" => schema.tables[tidx].is_private = v.eq_ignore_ascii_case("true"),
            "datacategory" => schema.tables[tidx].data_category = v.to_string(),
            _ => {}
        },
        BlockKind::Column(ci) => match key_low.as_str() {
            "datatype" => schema.columns[ci].data_type = normalize_tmdl_dtype(v),
            "formatstring" => schema.columns[ci].format_string = unquote_tmdl_prop(v),
            "displayfolder" => schema.columns[ci].display_folder = unquote_tmdl_prop(v),
            "summarizeby" => schema.columns[ci].summarize_by = map_summarize_by(v),
            "ishidden" => schema.columns[ci].is_hidden = v.eq_ignore_ascii_case("true"),
            "iskey" => schema.columns[ci].is_key = v.eq_ignore_ascii_case("true"),
            "isavailableinmdx" => {
                schema.columns[ci].is_available_in_mdx = !v.eq_ignore_ascii_case("false")
            }
            _ => {}
        },
        BlockKind::Measure(mi) => match key_low.as_str() {
            "formatstring" => schema.measures[mi].format_string = unquote_tmdl_prop(v),
            "displayfolder" => schema.measures[mi].display_folder = unquote_tmdl_prop(v),
            "ishidden" => schema.measures[mi].is_hidden = v.eq_ignore_ascii_case("true"),
            _ => {}
        },
        BlockKind::Partition(pi) => match key_low.as_str() {
            "mode" => schema.partitions[pi].mode = v.to_string(),
            "entityname" | "schemaname" | "expressionsource" | "query" => {
                if !schema.partitions[pi].query_definition.is_empty() {
                    schema.partitions[pi].query_definition.push('\n');
                }
                schema.partitions[pi]
                    .query_definition
                    .push_str(&format!("{}: {}", k.trim(), unquote_tmdl_prop(v)));
            }
            _ => {}
        },
        BlockKind::CalcGroup(gi) => {
            if key_low == "precedence" {
                schema.calculation_groups[gi].precedence = v.parse().unwrap_or(0);
            }
        }
        BlockKind::CalcItem(gi, ii) => {
            if key_low == "ordinal" {
                schema.calculation_groups[gi].items[ii].ordinal = v.parse().unwrap_or(0);
            }
        }
        BlockKind::Other => {}
    }
}

/// Load shared Power Query M expressions from `expressions.tmdl` (used by DirectLake
/// `expressionSource: DatabaseQuery` and shared M parameters).
pub fn load_tmdl_expressions(path: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if validate_tmdl_input_path(path).is_err() {
        return out;
    }
    let Ok(def_root) = resolve_definition_root(path) else {
        return out;
    };
    let expr_file = if def_root.is_dir() {
        def_root.join("expressions.tmdl")
    } else {
        return out;
    };
    if !expr_file.is_file() {
        return out;
    }
    let Ok(raw) = read_tmdl_file_bounded(&expr_file) else {
        return out;
    };
    let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let ind = indent_level(lines[i]);
        if ind == 0 {
            if let Some(rest) = trimmed.strip_prefix("expression ") {
                let (name_raw, expr_inline) = split_decl_and_expr(rest);
                let ename = unquote_tmdl_name(name_raw);
                let (body, next_i) = if let Some(first) = expr_inline {
                    read_tmdl_expression(first, &lines, i + 1, 0)
                } else {
                    (String::new(), i + 1)
                };
                if !ename.is_empty() && !body.is_empty() {
                    out.insert(ename, body);
                }
                i = next_i;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn unquote_tmdl_prop(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        return t[1..t.len() - 1].to_string();
    }
    t.to_string()
}

fn normalize_tmdl_dtype(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "int64" | "integer" | "wholenumber" => "int64".to_string(),
        "double" | "float" => "double".to_string(),
        "decimal" | "currency" => "decimal".to_string(),
        "datetime" | "date" => "datetime".to_string(),
        "boolean" | "bool" => "boolean".to_string(),
        "string" | "text" => "string".to_string(),
        "binary" => "binary".to_string(),
        other => other.to_string(),
    }
}

fn synthesize_offline_vertipaq(schema: &ModelSchema, collection_ms: u64) -> VertiPaqReport {
    let mut cols_per_table: HashMap<String, usize> = HashMap::new();
    for c in &schema.columns {
        *cols_per_table
            .entry(c.table_name.to_ascii_lowercase())
            .or_insert(0) += 1;
    }
    let mut parts_per_table: HashMap<String, usize> = HashMap::new();
    for p in &schema.partitions {
        *parts_per_table
            .entry(p.table_name.to_ascii_lowercase())
            .or_insert(0) += 1;
    }

    let tables: Vec<VertiPaqTableMetric> = schema
        .tables
        .iter()
        .map(|t| {
            let k = t.name.to_ascii_lowercase();
            VertiPaqTableMetric {
                table_name: t.name.clone(),
                row_count: 0,
                columns_count: cols_per_table.get(&k).copied().unwrap_or(0),
                partitions_count: parts_per_table.get(&k).copied().unwrap_or(1),
                data_size_bytes: 0,
                dictionary_size_bytes: 0,
                hierarchy_size_bytes: 0,
                relationships_size_bytes: 0,
                total_size_bytes: 0,
                pct_of_model: 0.0,
                ri_violations: 0,
            }
        })
        .collect();

    let columns: Vec<VertiPaqColumnMetric> = schema
        .columns
        .iter()
        .map(|c| VertiPaqColumnMetric {
            table_name: c.table_name.clone(),
            column_name: c.name.clone(),
            data_type: c.data_type.clone(),
            encoding: "UNKNOWN".to_string(),
            cardinality: 0,
            data_size_bytes: 0,
            dictionary_size_bytes: 0,
            hierarchy_size_bytes: 0,
            total_size_bytes: 0,
            pct_of_table: 0.0,
            pct_of_model: 0.0,
            segments_count: 0,
            is_available_in_mdx: c.is_available_in_mdx,
            is_hidden: c.is_hidden,
            column_type: c.column_type.clone(),
        })
        .collect();

    let relationships: Vec<VertiPaqRelationshipMetric> = schema
        .relationships
        .iter()
        .map(|r| VertiPaqRelationshipMetric {
            name: r.name.clone(),
            from_table: r.from_table.clone(),
            from_column: r.from_column.clone(),
            to_table: r.to_table.clone(),
            to_column: r.to_column.clone(),
            is_active: r.is_active,
            cross_filtering: r.cross_filtering.clone(),
            from_cardinality: 0,
            to_cardinality: 0,
            used_size_bytes: 0,
            missing_keys: 0,
            invalid_rows: 0,
            ri_check_status: "skipped".to_string(),
        })
        .collect();

    VertiPaqReport {
        summary: VertiPaqSummary {
            model_name: schema.database_name.clone(),
            collected_at_utc: chrono::Utc::now().to_rfc3339(),
            total_size_bytes: 0,
            table_count: tables.len(),
            column_count: columns.len(),
            measure_count: schema.measures.len(),
            relationship_count: relationships.len(),
            max_table_rows: 0,
            dmv_only: true,
            collection_ms,
            storage_metrics_complete: false,
            ri_checked_count: 0,
            ri_skipped_count: relationships.len(),
            ri_failed_count: 0,
        },
        tables,
        columns,
        relationships,
        diagnostics: vec![],
        measures: schema.measures.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tmdl_semantic_model_folder_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "streamline_tmdl_test_{}",
            uuid::Uuid::new_v4()
        ));
        let def = dir.join("SalesDemo.SemanticModel").join("definition");
        let tables_dir = def.join("tables");
        std::fs::create_dir_all(&tables_dir).unwrap();

        std::fs::write(def.join("model.tmdl"), "model SalesDemo\n\tculture: en-AU\n").unwrap();
        std::fs::write(
            def.join("relationships.tmdl"),
            "relationship rel_1\n\tcrossFilteringBehavior: bothDirections\n\tfromColumn: 'Fact Sales'.CustomerId\n\ttoColumn: Customer.CustomerId\n",
        )
        .unwrap();
        std::fs::write(
            tables_dir.join("Fact Sales.tmdl"),
            r#"/// Main sales transactions
table 'Fact Sales'
	column CustomerId
		dataType: int64
		summarizeBy: sum

	column MarginCalc = 'Fact Sales'[Revenue] - 'Fact Sales'[Cost]
		dataType: double

	/// Gross revenue measure
	measure 'Total Revenue' = SUM('Fact Sales'[Revenue])
		formatString: $#,0
		displayFolder: Finance

	measure 'Margin %' =
			```
			VAR _rev = [Total Revenue]
			RETURN _rev / 100
			```
		displayFolder: Finance
"#,
        )
        .unwrap();

        std::fs::write(
            tables_dir.join("Calendar.tmdl"),
            r#"table 'Calendar' =
		CALENDARAUTO()
	column Date
		dataType: dateTime
		isKey
"#,
        )
        .unwrap();

        let (schema, rep) = load_tmdl_folder(&dir.join("SalesDemo.SemanticModel")).unwrap();
        assert_eq!(schema.database_name, "SalesDemo");
        assert_eq!(schema.tables.len(), 2);
        assert!(schema.tables.iter().any(|t| t.name == "Fact Sales" && t.description == "Main sales transactions"));
        assert!(schema.columns.iter().any(|c| c.table_name == "Calendar" && c.name == "Date"));
        assert_eq!(schema.columns.len(), 3);
        assert_eq!(schema.measures.len(), 2);
        assert_eq!(schema.relationships.len(), 1);
        assert_eq!(schema.relationships[0].cross_filtering, "BothDirections");
        assert!(schema
            .measures
            .iter()
            .any(|m| m.name == "Margin %" && m.expression.contains("VAR _rev") && !m.expression.contains("```")));
        assert_eq!(rep.summary.measure_count, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
