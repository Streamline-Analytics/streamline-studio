//! Cross-Platform TMDL & Live XMLA Authoring Lite (v1.0.0 — macOS, Linux & Windows).
//!
//! Safely edits DAX measures (expression, description, formatString, displayFolder, isHidden, rename)
//! across BOTH local PBIP/TMDL folders and live Power BI / Fabric XMLA endpoints with:
//! 1. Exact before/after unified diff preview
//! 2. Automatic 36-rule Best Practice Analyzer (BPA) pre-check (flags newly introduced findings & resolved issues!)
//! 3. Atomic TMDL file updates OR write-gated TMSL `createOrReplace` deployment over pure-Rust XMLA-over-HTTPS!

use crate::bpa::run_bpa;
use crate::models::{
    BpaFinding, MeasureEditApplyResult, MeasureEditPreview, MeasureEditSpec, ModelMeasure,
    ModelSchema,
};
use crate::safety::{validate_model_object_name, validate_tmdl_input_path};
use crate::tmdl::load_tmdl_folder;
use serde_json::json;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn validate_measure_edit_spec(spec: &MeasureEditSpec) -> Result<(), String> {
    validate_model_object_name(&spec.table_name, "Table")?;
    validate_model_object_name(&spec.measure_name, "Measure")?;
    if let Some(ref nn) = spec.new_name {
        if !nn.trim().is_empty() {
            validate_model_object_name(nn, "New measure name")?;
        }
    }
    if spec.expression.trim().is_empty() {
        return Err("Measure DAX expression cannot be empty.".to_string());
    }
    if spec.expression.contains('\0') {
        return Err("Measure DAX expression contains an illegal NUL byte.".to_string());
    }
    if spec.expression.lines().any(|l| l.trim_start().starts_with("```")) {
        return Err("Measure DAX expression cannot contain a line starting with triple backticks (```), which conflicts with TMDL fenced blocks.".to_string());
    }
    for (field, val) in [
        ("Format string", spec.format_string.as_str()),
        ("Display folder", spec.display_folder.as_str()),
    ] {
        if val.chars().any(|c| c == '\r' || c == '\n' || c == '\0' || c.is_control()) {
            return Err(format!(
                "{} cannot contain line breaks or control characters.",
                field
            ));
        }
    }
    Ok(())
}

/// Build a safe TMSL `createOrReplace` JSON command to create or update a single DAX measure.
pub fn build_tmsl_create_or_replace_measure(
    database_name: &str,
    spec: &MeasureEditSpec,
) -> Result<String, String> {
    validate_measure_edit_spec(spec)?;
    let db = validate_model_object_name(database_name, "Database")?;
    let table = validate_model_object_name(&spec.table_name, "Table")?;
    if let Some(ref nn) = spec.new_name {
        let trimmed_new = nn.trim();
        if !trimmed_new.is_empty() && !trimmed_new.eq_ignore_ascii_case(spec.measure_name.trim()) {
            return Err(
                "Renaming a measure via live XMLA TMSL createOrReplace is blocked to prevent orphaned duplicate measures; rename in local PBIP/TMDL instead."
                    .to_string(),
            );
        }
    }
    let name = validate_model_object_name(&spec.measure_name, "Measure")?;

    let mut measure_obj = serde_json::Map::new();
    measure_obj.insert("name".to_string(), json!(name));
    measure_obj.insert("expression".to_string(), json!(spec.expression.trim()));
    if !spec.description.trim().is_empty() {
        measure_obj.insert("description".to_string(), json!(spec.description.trim()));
    }
    if !spec.format_string.trim().is_empty() {
        measure_obj.insert("formatString".to_string(), json!(spec.format_string.trim()));
    }
    if !spec.display_folder.trim().is_empty() {
        measure_obj.insert("displayFolder".to_string(), json!(spec.display_folder.trim()));
    }
    if let Some(hid) = spec.is_hidden {
        measure_obj.insert("isHidden".to_string(), json!(hid));
    }

    let payload = json!({
        "createOrReplace": {
            "object": {
                "database": db,
                "table": table,
                "measure": name,
            },
            "measure": measure_obj
        }
    });
    serde_json::to_string_pretty(&payload).map_err(|e| format!("TMSL serialization failed: {}", e))
}

/// Deterministic 128-bit revision fingerprint for optimistic concurrency checks between Preview and Apply.
pub fn compute_revision_fingerprint(bytes: &[u8]) -> String {
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for &b in bytes {
        hash ^= b as u128;
        hash = hash.wrapping_mul(0x0000000001000000000000000000013b);
    }
    format!("rev:{:032x}:{}", hash, bytes.len())
}

fn measure_snapshot_revision(existing: Option<&ModelMeasure>, table: &str, name: &str) -> String {
    let payload = match existing {
        Some(m) => format!(
            "existing|{}|{}|{}|{}|{}|{}|{}",
            m.table_name, m.name, m.expression, m.description, m.format_string, m.display_folder, m.is_hidden
        ),
        None => format!("new|{}|{}", table.trim(), name.trim()),
    };
    compute_revision_fingerprint(payload.as_bytes())
}

fn verify_expected_revision(expected: Option<&str>, actual: &str, target_desc: &str) -> Result<(), String> {
    if let Some(exp) = expected.map(str::trim).filter(|s| !s.is_empty()) {
        if exp != actual {
            return Err(format!(
                "Revision conflict on {}: the measure or TMDL file changed after your preview. Click Preview again to review the latest diff before applying.",
                target_desc
            ));
        }
    }
    Ok(())
}

/// Preview a live XMLA measure edit with visual unified diff, TMSL payload, and 36-rule BPA pre-check.
pub fn preview_xmla_measure_edit(
    schema: &ModelSchema,
    spec: &MeasureEditSpec,
) -> Result<MeasureEditPreview, String> {
    let db = if schema.database_name.trim().is_empty() {
        "Model"
    } else {
        schema.database_name.trim()
    };

    let existing = schema.measures.iter().find(|m| {
        m.table_name.eq_ignore_ascii_case(spec.table_name.trim())
            && m.name.eq_ignore_ascii_case(spec.measure_name.trim())
    });
    let base_revision = measure_snapshot_revision(existing, &spec.table_name, &spec.measure_name);
    let is_new = existing.is_none();

    let next_measure = build_updated_measure(existing, spec);
    let effective_spec = MeasureEditSpec {
        table_name: next_measure.table_name.clone(),
        measure_name: spec.measure_name.trim().to_string(),
        new_name: spec.new_name.clone(),
        expression: next_measure.expression.clone(),
        description: next_measure.description.clone(),
        format_string: next_measure.format_string.clone(),
        display_folder: next_measure.display_folder.clone(),
        is_hidden: Some(next_measure.is_hidden),
        expected_revision: spec.expected_revision.clone(),
    };
    let tmsl = build_tmsl_create_or_replace_measure(db, &effective_spec)?;

    let before_text = existing
        .map(render_measure_tmdl_block)
        .unwrap_or_else(|| format!("// (New measure '{}' in table '{}')\n", spec.measure_name.trim(), spec.table_name.trim()));
    let after_text = render_measure_tmdl_block(&next_measure);
    let unified_diff = build_unified_diff(&before_text, &after_text);

    let (bpa_before, bpa_after, new_f, res_f) = run_bpa_delta(schema, spec, &next_measure, "live");

    Ok(MeasureEditPreview {
        target_kind: "xmla".to_string(),
        target_location: format!("{} / '{}' [{}]", db, spec.table_name.trim(), next_measure.name),
        is_new_measure: is_new,
        before_text,
        after_text,
        unified_diff,
        tmsl_payload: tmsl,
        base_revision,
        bpa_before_score: bpa_before,
        bpa_after_score: bpa_after,
        bpa_new_findings: new_f,
        bpa_resolved_findings: res_f,
    })
}

/// Preview a local PBIP / TMDL measure edit with exact file diff & 36-rule BPA pre-check.
pub fn preview_tmdl_measure_edit(
    tmdl_path: &Path,
    spec: &MeasureEditSpec,
) -> Result<MeasureEditPreview, String> {
    validate_measure_edit_spec(spec)?;
    validate_tmdl_input_path(tmdl_path)?;
    let (schema, _) = load_tmdl_folder(tmdl_path)?;
    let table_file = resolve_table_tmdl_file(tmdl_path, &spec.table_name)?;
    let before_file = read_regular_utf8(&table_file)?;
    let base_revision = compute_revision_fingerprint(before_file.as_bytes());
    let existing = schema.measures.iter().find(|m| {
        m.table_name.eq_ignore_ascii_case(spec.table_name.trim())
            && m.name.eq_ignore_ascii_case(spec.measure_name.trim())
    });
    let is_new = existing.is_none();
    let next_measure = build_updated_measure(existing, spec);
    let after_file = splice_measure_into_tmdl(&before_file, spec.measure_name.trim(), &next_measure)?;

    let before_block = existing
        .map(render_measure_tmdl_block)
        .unwrap_or_else(|| format!("// (New measure '{}' appended to {})\n", next_measure.name, table_file.display()));
    let after_block = render_measure_tmdl_block(&next_measure);
    let unified_diff = build_unified_diff(&before_file, &after_file);
    let (bpa_before, bpa_after, new_f, res_f) = run_bpa_delta(&schema, spec, &next_measure, "tmdl");

    Ok(MeasureEditPreview {
        target_kind: "tmdl".to_string(),
        target_location: table_file.to_string_lossy().to_string(),
        is_new_measure: is_new,
        before_text: before_block,
        after_text: after_block,
        unified_diff,
        tmsl_payload: String::new(),
        base_revision,
        bpa_before_score: bpa_before,
        bpa_after_score: bpa_after,
        bpa_new_findings: new_f,
        bpa_resolved_findings: res_f,
    })
}

/// Atomically apply a measure edit to a local PBIP / `.SemanticModel` TMDL table file.
pub fn apply_tmdl_measure_edit(
    tmdl_path: &Path,
    spec: &MeasureEditSpec,
) -> Result<MeasureEditApplyResult, String> {
    validate_measure_edit_spec(spec)?;
    validate_tmdl_input_path(tmdl_path)?;
    let (schema, _) = load_tmdl_folder(tmdl_path)?;
    let table_file = resolve_table_tmdl_file(tmdl_path, &spec.table_name)?;
    let before_file = read_regular_utf8(&table_file)?;
    let current_rev = compute_revision_fingerprint(before_file.as_bytes());
    verify_expected_revision(
        spec.expected_revision.as_deref(),
        &current_rev,
        &table_file.display().to_string(),
    )?;
    let existing = schema.measures.iter().find(|m| {
        m.table_name.eq_ignore_ascii_case(spec.table_name.trim())
            && m.name.eq_ignore_ascii_case(spec.measure_name.trim())
    });
    let next_measure = build_updated_measure(existing, spec);
    let after_file = splice_measure_into_tmdl(&before_file, spec.measure_name.trim(), &next_measure)?;

    // Atomic write via sibling temp file + rename
    let parent = table_file
        .parent()
        .ok_or_else(|| "Invalid TMDL file parent directory.".to_string())?;
    let tmp_name = format!(
        ".{}.tmp.{}",
        table_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("table.tmdl"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = parent.join(tmp_name);
    std::fs::write(&tmp_path, after_file.as_bytes())
        .map_err(|e| format!("Failed writing temp TMDL file: {}", e))?;
    if let Err(e) = std::fs::rename(&tmp_path, &table_file) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("Failed replacing TMDL file atomically: {}", e));
    }

    let (_, bpa_after, new_f, _) = run_bpa_delta(&schema, spec, &next_measure, "tmdl");
    let new_errors = new_f.iter().filter(|f| f.severity == "error").count();

    Ok(MeasureEditApplyResult {
        target_kind: "tmdl".to_string(),
        target_location: table_file.to_string_lossy().to_string(),
        measure_name: next_measure.name.clone(),
        table_name: next_measure.table_name.clone(),
        message: format!(
            "Saved measure '{}' to {} (BPA health: {}/100).",
            next_measure.name,
            table_file.file_name().and_then(|s| s.to_str()).unwrap_or("table.tmdl"),
            bpa_after
        ),
        bpa_after_score: bpa_after,
        bpa_new_errors: new_errors,
    })
}

fn build_updated_measure(existing: Option<&ModelMeasure>, spec: &MeasureEditSpec) -> ModelMeasure {
    let target_name = spec
        .new_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(spec.measure_name.trim())
        .to_string();
    ModelMeasure {
        id: existing.map(|m| m.id.clone()).unwrap_or_else(|| format!("m_{}", target_name)),
        table_id: existing.map(|m| m.table_id.clone()).unwrap_or_default(),
        table_name: spec.table_name.trim().to_string(),
        name: target_name,
        expression: spec.expression.trim().to_string(),
        format_string: spec.format_string.trim().to_string(),
        display_folder: spec.display_folder.trim().to_string(),
        description: spec.description.trim().to_string(),
        is_hidden: spec.is_hidden.unwrap_or_else(|| existing.map(|m| m.is_hidden).unwrap_or(false)),
    }
}

fn run_bpa_delta(
    schema: &ModelSchema,
    spec: &MeasureEditSpec,
    next_measure: &ModelMeasure,
    source_kind: &str,
) -> (u8, u8, Vec<BpaFinding>, Vec<BpaFinding>) {
    let before = run_bpa(Some(schema), None, source_kind, None);
    let mut after_schema = schema.clone();
    if let Some(m) = after_schema.measures.iter_mut().find(|m| {
        m.table_name.eq_ignore_ascii_case(spec.table_name.trim())
            && m.name.eq_ignore_ascii_case(spec.measure_name.trim())
    }) {
        *m = next_measure.clone();
    } else {
        after_schema.measures.push(next_measure.clone());
    }
    let after = run_bpa(Some(&after_schema), None, source_kind, None);

    let key = |f: &BpaFinding| format!("{}::{}::{}", f.rule_id, f.object_name.to_ascii_lowercase(), f.message);
    let before_keys: HashSet<String> = before.findings.iter().map(key).collect();
    let after_keys: HashSet<String> = after.findings.iter().map(key).collect();

    let new_findings: Vec<BpaFinding> = after
        .findings
        .iter()
        .filter(|f| !before_keys.contains(&key(f)))
        .cloned()
        .collect();
    let resolved_findings: Vec<BpaFinding> = before
        .findings
        .iter()
        .filter(|f| !after_keys.contains(&key(f)))
        .cloned()
        .collect();

    (before.health_score, after.health_score, new_findings, resolved_findings)
}

fn quote_tmdl_ident(name: &str) -> String {
    const RESERVED: &[&str] = &[
        "table", "measure", "column", "partition", "hierarchy", "model", "annotation",
        "relationship", "role", "perspective", "culture", "expression", "datasource",
        "ishidden", "formatstring", "displayfolder", "lineagetag", "variation",
    ];
    let starts_valid = name
        .chars()
        .next()
        .map(|c| c.is_ascii_alphabetic() || c == '_')
        .unwrap_or(false);
    let all_ident = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let is_reserved = RESERVED.iter().any(|kw| name.eq_ignore_ascii_case(kw));
    if starts_valid && all_ident && !is_reserved {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

/// Format a measure as clean TMDL block syntax with caller-specified indentation, newline style,
/// and any preserved extra property/annotation/lineageTag lines from an existing measure block.
fn render_measure_tmdl_block_preserving(
    m: &ModelMeasure,
    measure_indent: &str,
    prop_indent: &str,
    preserved_extra_lines: &[String],
) -> String {
    let mut out = String::new();
    if !m.description.trim().is_empty() {
        for line in m.description.trim().lines() {
            out.push_str(&format!("{}/// {}\n", measure_indent, line.trim()));
        }
    }
    let qname = quote_tmdl_ident(&m.name);
    let expr = m.expression.trim();
    if expr.contains('\n') {
        out.push_str(&format!("{}measure {} =\n", measure_indent, qname));
        out.push_str(&format!("{}```\n", prop_indent));
        for line in expr.lines() {
            out.push_str(&format!("{}{}\n", prop_indent, line));
        }
        out.push_str(&format!("{}```\n", prop_indent));
    } else {
        out.push_str(&format!("{}measure {} = {}\n", measure_indent, qname, expr));
    }
    if !m.format_string.trim().is_empty() {
        out.push_str(&format!("{}formatString: {}\n", prop_indent, m.format_string.trim()));
    }
    if !m.display_folder.trim().is_empty() {
        out.push_str(&format!("{}displayFolder: {}\n", prop_indent, m.display_folder.trim()));
    }
    if m.is_hidden {
        out.push_str(&format!("{}isHidden\n", prop_indent));
    }
    for extra in preserved_extra_lines {
        out.push_str(extra);
        out.push('\n');
    }
    out
}

/// Format a measure as clean, canonical TMDL block syntax (indented with 1 tab under `table`).
pub fn render_measure_tmdl_block(m: &ModelMeasure) -> String {
    render_measure_tmdl_block_preserving(m, "\t", "\t\t", &[])
}

/// Detect the indentation unit used by declarations inside a TMDL file (e.g. `\t` or 4 spaces).
fn detect_tmdl_indents(lines: &[&str], header_line: Option<&str>) -> (String, String) {
    let sample = header_line.or_else(|| {
        lines.iter().copied().find(|l| {
            let t = l.trim_start();
            !t.is_empty()
                && (t.starts_with("measure ")
                    || t.starts_with("column ")
                    || t.starts_with("partition ")
                    || t.starts_with("hierarchy "))
        })
    });
    if let Some(line) = sample {
        let trimmed = line.trim_start();
        let ws = &line[..line.len() - trimmed.len()];
        if !ws.is_empty() {
            return (ws.to_string(), format!("{}{}", ws, ws));
        }
    }
    ("\t".to_string(), "\t\t".to_string())
}

/// Check if a TMDL property line is one of the known measure properties managed by `MeasureEditSpec`.
fn is_managed_tmdl_measure_prop(trimmed: &str) -> bool {
    let low = trimmed.to_ascii_lowercase();
    low.starts_with("formatstring:")
        || low.starts_with("formatstring =")
        || low.starts_with("displayfolder:")
        || low.starts_with("displayfolder =")
        || low == "ishidden"
        || low.starts_with("ishidden:")
        || low.starts_with("ishidden =")
        || low.starts_with("description:")
        || low.starts_with("description =")
}

/// Extract the body of an existing measure block (`lines[header_idx..block_end]`), returning:
/// - `block_end`: exclusive index of the end of the measure block
/// - `preserved_extra_lines`: all unknown properties (`lineageTag`, `annotation`, `kpi`, `changedProperty`, etc.)
/// Fails with an explicit error if an expression fence (` ``` `) is unterminated!
fn scan_existing_tmdl_measure_block(
    lines: &[&str],
    header_idx: usize,
    indent_len: usize,
    rest_after_measure: &str,
) -> Result<(usize, Vec<String>), String> {
    // Locate expression body end & scan all properties inside the measure block
    let mut j = header_idx + 1;
    let mut in_fence = header_opens_tmdl_fence(rest_after_measure);
    let expr_inline_closed = !header_has_empty_expr(rest_after_measure) && !in_fence;
    let mut in_multiline_unquoted_expr = false;
    let mut expr_min_indent: Option<usize> = None;

    // Collect line indices belonging to the DAX expression so we don't mistakenly re-emit old DAX lines as properties
    let mut expr_line_indices: HashSet<usize> = HashSet::new();

    // If header had empty expression (`measure X =`), check if next non-blank line opens a fence or indented expression
    if !expr_inline_closed && !in_fence {
        let mut peek = j;
        while peek < lines.len() && lines[peek].trim().is_empty() {
            peek += 1;
        }
        if peek < lines.len() {
            let pt = lines[peek].trim_start();
            let p_indent = lines[peek].len() - pt.len();
            if p_indent > indent_len {
                if let Some(after_open) = pt.strip_prefix("```") {
                    expr_line_indices.insert(peek);
                    if after_open.contains("```") {
                        // Next-line single-line fenced expression (` ```expr``` `) — closes on the SAME line!
                        j = peek + 1;
                    } else {
                        in_fence = true;
                        j = peek + 1;
                    }
                } else if !is_tmdl_property_start(pt) {
                    in_multiline_unquoted_expr = true;
                    expr_min_indent = Some(p_indent);
                }
            }
        }
    }

    while j < lines.len() {
        let raw = lines[j];
        let lt = raw.trim_start();
        let j_indent = raw.len() - lt.len();

        if in_fence {
            expr_line_indices.insert(j);
            if lt.starts_with("```") {
                in_fence = false;
            }
            j += 1;
            continue;
        }

        if !lt.is_empty() && j_indent <= indent_len {
            break;
        }

        if in_multiline_unquoted_expr {
            if lt.is_empty() {
                expr_line_indices.insert(j);
                j += 1;
                continue;
            }
            let min_ind = expr_min_indent.unwrap_or(j_indent);
            if j_indent <= min_ind && is_tmdl_property_start(lt) {
                in_multiline_unquoted_expr = false;
                // fall through to property handling
            } else {
                expr_line_indices.insert(j);
                j += 1;
                continue;
            }
        }

        // Handle any nested triple-backtick fence inside a property (e.g., `annotation PBI_Id = ```...````)
        if let Some(eq_pos) = lt.find('=') {
            let after_eq = lt[eq_pos + 1..].trim();
            if let Some(after_open) = after_eq.strip_prefix("```") {
                if !after_open.contains("```") {
                    // Advance past nested annotation fence
                    j += 1;
                    let mut closed = false;
                    while j < lines.len() {
                        if lines[j].trim_start().starts_with("```") {
                            closed = true;
                            j += 1;
                            break;
                        }
                        j += 1;
                    }
                    if !closed {
                        return Err(
                            "Refusing to edit TMDL: unterminated triple-backtick block inside measure metadata."
                                .to_string(),
                        );
                    }
                    continue;
                }
            }
        }

        j += 1;
    }

    if in_fence {
        return Err(
            "Refusing to edit TMDL: unterminated triple-backtick expression fence detected."
                .to_string(),
        );
    }

    let mut block_end = j;
    while block_end > header_idx + 1 && lines[block_end - 1].trim().is_empty() {
        block_end -= 1;
    }

    // Collect all non-expression, non-managed property lines (e.g. `lineageTag`, `annotation`, `changedProperty`, `kpi`).
    // C02: Only strip managed properties at direct child indentation & outside nested triple-backtick fences so
    // nested `kpi` sub-blocks (`description:`, `formatString:`) and fenced annotations are preserved verbatim!
    let mut direct_prop_indent: Option<usize> = None;
    for idx in (header_idx + 1)..block_end {
        if expr_line_indices.contains(&idx) {
            continue;
        }
        let raw = lines[idx];
        let lt = raw.trim_start();
        if lt.is_empty() {
            continue;
        }
        let ind = raw.len() - lt.len();
        if ind > indent_len {
            direct_prop_indent = Some(direct_prop_indent.map_or(ind, |cur| cur.min(ind)));
        }
    }
    let mut preserved: Vec<String> = Vec::new();
    let mut k = header_idx + 1;
    let mut in_preserved_fence = false;
    while k < block_end {
        if expr_line_indices.contains(&k) {
            k += 1;
            continue;
        }
        let raw = lines[k];
        let lt = raw.trim_start();
        let p_ind = raw.len() - lt.len();
        if in_preserved_fence {
            preserved.push(raw.to_string());
            if lt.starts_with("```") {
                in_preserved_fence = false;
            }
            k += 1;
            continue;
        }
        if lt.is_empty() {
            k += 1;
            continue;
        }
        let is_direct_level = direct_prop_indent.map_or(true, |d| p_ind <= d);
        if is_direct_level && is_managed_tmdl_measure_prop(lt) {
            // Skip direct managed property (and any indented continuation lines belonging to it)
            k += 1;
            while k < block_end {
                let next_lt = lines[k].trim_start();
                let next_ind = lines[k].len() - next_lt.len();
                if !next_lt.is_empty() && next_ind <= p_ind {
                    break;
                }
                k += 1;
            }
            continue;
        }
        // Track multiline fenced annotation/sub-block (`annotation Foo = ``` `)
        if let Some(after_eq) = lt.split_once('=').map(|(_, r)| r.trim_start()) {
            if let Some(after_open) = after_eq.strip_prefix("```") {
                if !after_open.contains("```") {
                    in_preserved_fence = true;
                }
            }
        }
        preserved.push(raw.to_string());
        k += 1;
    }

    Ok((block_end, preserved))
}

fn header_has_empty_expr(rest: &str) -> bool {
    let mut in_sq = false;
    let mut chars = rest.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if in_sq && matches!(chars.peek(), Some((_, '\''))) {
                let _ = chars.next();
            } else {
                in_sq = !in_sq;
            }
        } else if ch == '=' && !in_sq {
            return rest[idx + 1..].trim().is_empty();
        }
    }
    true
}

fn is_tmdl_property_start(trimmed: &str) -> bool {
    let low = trimmed.to_ascii_lowercase();
    is_managed_tmdl_measure_prop(trimmed)
        || low.starts_with("lineagetag:")
        || low.starts_with("annotation ")
        || low.starts_with("changedproperty")
        || low.starts_with("datatype:")
        || low.starts_with("kpi")
        || low.starts_with("extendedproperty ")
        || low.starts_with("detailrowsdefinition")
        || low.starts_with("formatstringdefinition")
}

/// Replace an existing measure block inside a `<table>.tmdl` file, or append it cleanly if new.
/// Preserves newline style (`\r\n` vs `\n`), indentation (spaces or tabs), final newline, and
/// all untouched metadata (`lineageTag`, `annotation`, etc.), and verifies via post-splice parse
/// that every untouched measure, column, and partition survives intact!
pub fn splice_measure_into_tmdl(
    content: &str,
    original_measure_name: &str,
    updated: &ModelMeasure,
) -> Result<String, String> {
    let uses_crlf = content.contains("\r\n");
    let had_trailing_nl = content.ends_with('\n');
    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let target_low = original_measure_name.trim().to_ascii_lowercase();

    let mut before_schema = ModelSchema::default();
    crate::tmdl::parse_table_or_generic_tmdl(&normalized, &mut before_schema);

    let mut match_start: Option<usize> = None;
    let mut match_header_line: Option<&str> = None;
    let mut match_end: usize = lines.len();
    let mut preserved_extra_lines: Vec<String> = Vec::new();

    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        let indent_len = lines[i].len() - trimmed.len();
        if let Some(rest) = trimmed.strip_prefix("measure ") {
            let mname = extract_tmdl_measure_header_name(rest);
            if mname.to_ascii_lowercase() == target_low {
                // Include contiguous `///` doc comments immediately preceding the measure
                let mut start = i;
                while start > 0 && lines[start - 1].trim_start().starts_with("///") {
                    start -= 1;
                }
                match_start = Some(start);
                match_header_line = Some(lines[i]);
                let (bend, preserved) = scan_existing_tmdl_measure_block(&lines, i, indent_len, rest)?;
                match_end = bend;
                preserved_extra_lines = preserved;
                break;
            }
        }
        i += 1;
    }

    let (measure_indent, prop_indent) = detect_tmdl_indents(&lines, match_header_line);
    let rendered = render_measure_tmdl_block_preserving(
        updated,
        &measure_indent,
        &prop_indent,
        &preserved_extra_lines,
    );

    let mut out = String::with_capacity(normalized.len() + rendered.len() + 32);
    if let Some(s) = match_start {
        for line in &lines[..s] {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str(&rendered);
        if match_end < lines.len() && !lines[match_end].trim().is_empty() {
            out.push('\n');
        }
        for line in &lines[match_end..] {
            out.push_str(line);
            out.push('\n');
        }
    } else {
        // Insert before first `partition ` if present, otherwise append at end
        let insert_pos = lines
            .iter()
            .position(|l| l.trim_start().starts_with("partition "))
            .unwrap_or(lines.len());
        for line in &lines[..insert_pos] {
            out.push_str(line);
            out.push('\n');
        }
        if insert_pos > 0 && !lines[insert_pos - 1].trim().is_empty() {
            out.push('\n');
        }
        out.push_str(&rendered);
        if insert_pos < lines.len() {
            out.push('\n');
            for line in &lines[insert_pos..] {
                out.push_str(line);
                out.push('\n');
            }
        }
    }

    // Post-splice round-trip parse safety check: verify every untouched measure, column & partition survived,
    // AND verify the updated measure itself parsed cleanly without creating a duplicate name collision (C01)!
    let updated_low = updated.name.to_ascii_lowercase();
    if updated_low != target_low
        && before_schema
            .measures
            .iter()
            .any(|m| m.name.eq_ignore_ascii_case(&updated.name))
    {
        return Err(format!(
            "TMDL safety check aborted write: cannot rename '{}' to '{}' because a measure with that name already exists in this table.",
            original_measure_name, updated.name
        ));
    }
    let mut after_schema = ModelSchema::default();
    crate::tmdl::parse_table_or_generic_tmdl(&out, &mut after_schema);
    let after_measure_names: HashSet<String> = after_schema
        .measures
        .iter()
        .map(|m| m.name.to_ascii_lowercase())
        .collect();
    if !after_measure_names.contains(&updated_low) {
        return Err(format!(
            "TMDL safety check aborted write: updated measure '{}' failed to round-trip parse cleanly.",
            updated.name
        ));
    }
    for bm in &before_schema.measures {
        let bm_low = bm.name.to_ascii_lowercase();
        if bm_low != target_low && !after_measure_names.contains(&bm_low) {
            return Err(format!(
                "TMDL safety check aborted write: untouched measure '{}' would have been lost.",
                bm.name
            ));
        }
    }
    if after_schema.partitions.len() < before_schema.partitions.len() {
        return Err(format!(
            "TMDL safety check aborted write: partition count dropped from {} to {}.",
            before_schema.partitions.len(),
            after_schema.partitions.len()
        ));
    }
    if after_schema.columns.len() < before_schema.columns.len() {
        return Err(format!(
            "TMDL safety check aborted write: column count dropped from {} to {}.",
            before_schema.columns.len(),
            after_schema.columns.len()
        ));
    }

    if !had_trailing_nl && out.ends_with('\n') {
        out.pop();
    }
    if uses_crlf {
        out = out.replace('\n', "\r\n");
    }
    Ok(out)
}

fn header_opens_tmdl_fence(rest: &str) -> bool {
    let mut in_sq = false;
    let mut chars = rest.char_indices().peekable();
    let mut eq_idx: Option<usize> = None;
    while let Some((idx, ch)) = chars.next() {
        if ch == '\'' {
            if in_sq && matches!(chars.peek(), Some((_, '\''))) {
                let _ = chars.next();
            } else {
                in_sq = !in_sq;
            }
        } else if ch == '=' && !in_sq {
            eq_idx = Some(idx);
            break;
        }
    }
    let Some(pos) = eq_idx else {
        return false;
    };
    let expr_part = rest[pos + 1..].trim();
    if let Some(after_open) = expr_part.strip_prefix("```") {
        !after_open.contains("```")
    } else {
        false
    }
}

fn extract_tmdl_measure_header_name(rest: &str) -> String {
    let t = rest.trim();
    if let Some(after_q) = t.strip_prefix('\'') {
        let mut name = String::new();
        let chars: Vec<char> = after_q.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '\'' {
                if i + 1 < chars.len() && chars[i + 1] == '\'' {
                    name.push('\'');
                    i += 2;
                    continue;
                }
                break;
            }
            name.push(chars[i]);
            i += 1;
        }
        return name;
    }
    t.split('=').next().unwrap_or(t).trim().to_string()
}

fn is_non_symlink_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false)
}

fn is_non_symlink_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| !m.file_type().is_symlink() && m.is_file())
        .unwrap_or(false)
}

fn resolve_table_tmdl_file(tmdl_path: &Path, table_name: &str) -> Result<PathBuf, String> {
    let want = validate_model_object_name(table_name, "Table")?;
    if is_non_symlink_file(tmdl_path)
        && tmdl_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case("tmdl"))
            .unwrap_or(false)
    {
        let txt = read_regular_utf8(tmdl_path)?;
        let defines_table = txt.lines().any(|l| {
            let t = l.trim();
            if let Some(rest) = t.strip_prefix("table ") {
                let name = extract_tmdl_measure_header_name(rest);
                name.eq_ignore_ascii_case(&want)
            } else {
                false
            }
        });
        if !defines_table {
            return Err(format!(
                "TMDL file '{}' does not define table '{}'.",
                tmdl_path.display(),
                want
            ));
        }
        return Ok(tmdl_path.to_path_buf());
    }

    // Locate `definition/tables` under `.SemanticModel`, PBIP root, or `definition/`
    // verifying every traversed directory segment is NOT a symlink.
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();
    let base = if is_non_symlink_file(tmdl_path) {
        tmdl_path.parent().unwrap_or(tmdl_path)
    } else {
        tmdl_path
    };
    if is_non_symlink_dir(&base.join("tables")) {
        candidate_dirs.push(base.join("tables"));
    }
    let def_dir = base.join("definition");
    if is_non_symlink_dir(&def_dir) && is_non_symlink_dir(&def_dir.join("tables")) {
        candidate_dirs.push(def_dir.join("tables"));
    }
    if is_non_symlink_dir(base) {
        if let Ok(entries) = std::fs::read_dir(base) {
            for e in entries.flatten() {
                let p = e.path();
                if is_non_symlink_dir(&p) {
                    let n = e.file_name().to_string_lossy().to_string();
                    if n.ends_with(".SemanticModel") || n.ends_with(".Dataset") {
                        let sub_def = p.join("definition");
                        if is_non_symlink_dir(&sub_def) && is_non_symlink_dir(&sub_def.join("tables")) {
                            candidate_dirs.push(sub_def.join("tables"));
                        }
                    }
                }
            }
        }
    }

    let want_file = format!("{}.tmdl", want).to_ascii_lowercase();
    for dir in candidate_dirs {
        if !is_non_symlink_dir(&dir) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let p = e.path();
                if !is_non_symlink_file(&p) {
                    continue;
                }
                let fname = e.file_name().to_string_lossy().to_ascii_lowercase();
                if fname == want_file {
                    return Ok(p);
                }
            }
        }
    }

    Err(format!(
        "Could not locate TMDL file for table '{}' under '{}'.",
        want,
        tmdl_path.display()
    ))
}

fn read_regular_utf8(path: &Path) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("Refused symlink or non-regular file '{}'.", path.display()));
    }
    if meta.len() > 16 * 1024 * 1024 {
        return Err(format!("Refused file '{}' exceeding 16 MB.", path.display()));
    }
    std::fs::read_to_string(path).map_err(|e| format!("Failed reading '{}': {}", path.display(), e))
}

/// Produce a clean line-by-line unified diff between `before` and `after`.
pub fn build_unified_diff(before: &str, after: &str) -> String {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let mut out = String::from("--- before\n+++ after\n");
    let max_len = a.len().max(b.len());
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < (a.len() - prefix)
        && suffix < (b.len() - prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    if prefix == a.len() && prefix == b.len() {
        out.push_str("(no changes)\n");
        return out;
    }
    let ctx_start = prefix.saturating_sub(2);
    let a_end = a.len().saturating_sub(suffix);
    let b_end = b.len().saturating_sub(suffix);
    let ctx_after_end = (a_end + 2).min(a.len());

    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        (ctx_after_end - ctx_start).max(1),
        ctx_start + 1,
        ((b_end - ctx_start) + (ctx_after_end - a_end)).max(1)
    ));
    for line in &a[ctx_start..prefix] {
        out.push_str(&format!(" {}\n", line));
    }
    for line in &a[prefix..a_end] {
        out.push_str(&format!("-{}\n", line));
    }
    for line in &b[prefix..b_end] {
        out.push_str(&format!("+{}\n", line));
    }
    for line in &a[a_end..ctx_after_end] {
        out.push_str(&format!(" {}\n", line));
    }
    let _ = max_len;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_and_atomically_applies_tmdl_measure_edit_with_bpa_precheck() {
        let dir = std::env::temp_dir().join(format!("streamline_author_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tables_dir = dir.join("Contoso.SemanticModel").join("definition").join("tables");
        std::fs::create_dir_all(&tables_dir).unwrap();
        std::fs::write(
            dir.join("Contoso.SemanticModel").join("definition").join("model.tmdl"),
            "model Contoso\n",
        )
        .unwrap();
        std::fs::write(
            tables_dir.join("FactSales.tmdl"),
            "table FactSales\n\tcolumn Amount\n\t\tdataType: double\n\n\tmeasure 'Gross Margin %' = SUM('FactSales'[Amount]) / 100\n\n\tpartition FactSales = m\n\t\tmode: import\n",
        )
        .unwrap();

        let spec = MeasureEditSpec {
            table_name: "FactSales".into(),
            measure_name: "Gross Margin %".into(),
            new_name: None,
            expression: "DIVIDE(SUM('FactSales'[Amount]), 100)".into(),
            description: "Gross margin percentage using safe DIVIDE".into(),
            format_string: "0.0%".into(),
            display_folder: "KPIs\\Profitability".into(),
            is_hidden: Some(false),
            expected_revision: None,
        };

        let preview = preview_tmdl_measure_edit(&dir.join("Contoso.SemanticModel"), &spec).unwrap();
        assert!(!preview.is_new_measure);
        assert!(!preview.base_revision.is_empty());
        assert!(preview.unified_diff.contains("+"));
        assert!(preview.bpa_after_score >= preview.bpa_before_score);

        // Stale revision must be rejected
        let mut stale_spec = spec.clone();
        stale_spec.expected_revision = Some("rev:00000000000000000000000000000000:0".to_string());
        assert!(apply_tmdl_measure_edit(&dir.join("Contoso.SemanticModel"), &stale_spec).is_err());

        // Matching revision succeeds
        let mut apply_spec = spec.clone();
        apply_spec.expected_revision = Some(preview.base_revision.clone());
        let res = apply_tmdl_measure_edit(&dir.join("Contoso.SemanticModel"), &apply_spec).unwrap();
        assert_eq!(res.measure_name, "Gross Margin %");
        let updated_disk = std::fs::read_to_string(tables_dir.join("FactSales.tmdl")).unwrap();
        assert!(updated_disk.contains("DIVIDE(SUM('FactSales'[Amount]), 100)"));
        assert!(updated_disk.contains("formatString: 0.0%"));
        assert!(updated_disk.contains("displayFolder: KPIs\\Profitability"));
        assert!(updated_disk.contains("/// Gross margin percentage using safe DIVIDE"));

        // Verify TMSL createOrReplace generator
        let tmsl = build_tmsl_create_or_replace_measure("Contoso", &spec).unwrap();
        assert!(tmsl.contains("\"createOrReplace\""));
        assert!(tmsl.contains("\"Gross Margin %\""));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn splice_preserves_trailing_measures_and_partition_on_same_line_fenced_measure() {
        let input = concat!(
            "table FactSales\n",
            "\tmeasure 'Complex KPI' = ```\n",
            "\t\tVAR a = SUM('FactSales'[Amount])\n",
            "\t\tRETURN a * 2\n",
            "\t\t```\n",
            "\t\tformatString: 0.0%\n",
            "\n",
            "\tmeasure 'Trailing KPI' = SUM('FactSales'[Amount])\n",
            "\n",
            "\tpartition FactSales = m\n",
            "\t\tmode: import\n"
        );
        let updated = ModelMeasure {
            id: "m_1".into(),
            table_id: "t_1".into(),
            table_name: "FactSales".into(),
            name: "Complex KPI".into(),
            expression: "SUM('FactSales'[Amount])".into(),
            description: "Updated KPI".into(),
            format_string: "#,##0".into(),
            display_folder: String::new(),
            is_hidden: false,
        };
        let out = splice_measure_into_tmdl(input, "Complex KPI", &updated).unwrap();
        assert!(out.contains("measure 'Complex KPI' = SUM('FactSales'[Amount])"));
        assert!(out.contains("measure 'Trailing KPI' = SUM('FactSales'[Amount])"));
        assert!(out.contains("partition FactSales = m"));
    }

    #[test]
    fn splice_handles_next_line_single_line_fence_unterminated_fence_and_preserves_metadata_crlf_spaces() {
        // C01 regression: next-line single-line fence ` ```1``` ` must NOT swallow following measure & partition!
        let single_line_fence = "table T\r\n    measure Net =\r\n        ```1```\r\n        lineageTag: 11111111-1111-1111-1111-111111111111\r\n        annotation CustomTag = KeepMe\r\n\r\n    measure Gross = SUM(T[A])\r\n\r\n    partition T = m\r\n        mode: import\r\n";
        let updated = ModelMeasure {
            id: "m_net".into(),
            table_id: "t_1".into(),
            table_name: "T".into(),
            name: "Net".into(),
            expression: "2".into(),
            description: String::new(),
            format_string: "#,##0".into(),
            display_folder: String::new(),
            is_hidden: false,
        };
        let out = splice_measure_into_tmdl(single_line_fence, "Net", &updated).unwrap();
        // C01: trailing measure and partition survive
        assert!(out.contains("measure Gross = SUM(T[A])"), "Trailing measure vanished: {}", out);
        assert!(out.contains("partition T = m"), "Partition vanished: {}", out);
        // C02: lineageTag, custom annotation, 4-space indentation, and CRLF line endings all survive!
        assert!(out.contains("lineageTag: 11111111-1111-1111-1111-111111111111"), "lineageTag lost: {}", out);
        assert!(out.contains("annotation CustomTag = KeepMe"), "annotation lost: {}", out);
        assert!(out.contains("    measure Net = 2\r\n"), "4-space indent or CRLF lost: {:?}", out);
        assert!(out.contains("        formatString: #,##0\r\n"), "8-space prop indent lost: {:?}", out);
        assert!(!out.contains('\t'), "Tabs must not be injected into space-indented file: {:?}", out);

        // C01 malformed/unterminated fence must be rejected cleanly without corrupting file
        let broken = "table T\n\tmeasure Net =\n\t\t```\n\t\tSUM(T[A])\n\tmeasure Gross = 1\n";
        assert!(
            splice_measure_into_tmdl(broken, "Net", &updated).is_err(),
            "Unterminated fence must fail"
        );
    }
}
