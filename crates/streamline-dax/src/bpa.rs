//! Tabular-Editor-Style Best Practice Analyzer (BPA) — 36 high-signal rules across 5 categories:
//! Performance, DAX Expressions, Formatting & UX, Maintenance, and Error Prevention.
//!
//! Runs identically against live Semantic Models (`schema + vertipaq`), offline `.vpax`
//! archives, and offline Git PBIP/TMDL folders (`--tmdl`).

use crate::dmv::extract_dax_references_detailed;
use crate::models::{
    BpaFinding, BpaReport, BpaRuleSummary, ModelColumn, ModelMeasure, ModelRelationship,
    ModelSchema, ModelTable, VertiPaqReport,
};
use crate::safety::strip_dax_comments_and_literals;
use std::collections::{HashMap, HashSet};

pub const TOTAL_BPA_RULES: usize = 36;

/// Run all 36 Best Practice Analyzer rules against any combination of `ModelSchema` and/or `VertiPaqReport`.
pub fn run_bpa(
    schema: Option<&ModelSchema>,
    vertipaq: Option<&VertiPaqReport>,
    source_kind: &str,
    min_severity: Option<&str>,
) -> BpaReport {
    let model_name = schema
        .map(|s| s.database_name.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| vertipaq.map(|v| v.summary.model_name.clone()))
        .unwrap_or_else(|| "Semantic Model".to_string());

    let mut findings: Vec<BpaFinding> = Vec::new();

    // Unified views over schema + vertipaq
    let tables: Vec<ModelTable> = if let Some(s) = schema {
        s.tables.clone()
    } else if let Some(v) = vertipaq {
        v.tables
            .iter()
            .map(|t| ModelTable {
                id: String::new(),
                name: t.table_name.clone(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: t.table_name.starts_with("LocalDateTable_")
                    || t.table_name.starts_with("DateTableTemplate_"),
            })
            .collect()
    } else {
        vec![]
    };

    let columns: Vec<ModelColumn> = if let Some(s) = schema {
        s.columns.clone()
    } else if let Some(v) = vertipaq {
        v.columns
            .iter()
            .map(|c| ModelColumn {
                id: String::new(),
                table_id: String::new(),
                table_name: c.table_name.clone(),
                name: c.column_name.clone(),
                data_type: c.data_type.clone(),
                column_type: c.column_type.clone(),
                expression: String::new(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: c.is_hidden,
                is_key: false,
                is_available_in_mdx: c.is_available_in_mdx,
                summarize_by: String::new(),
                description: String::new(),
            })
            .collect()
    } else {
        vec![]
    };

    let measures: Vec<ModelMeasure> = if let Some(s) = schema {
        s.measures.clone()
    } else if let Some(v) = vertipaq {
        v.measures.clone()
    } else {
        vec![]
    };

    let relationships: Vec<ModelRelationship> = if let Some(s) = schema {
        s.relationships.clone()
    } else if let Some(v) = vertipaq {
        v.relationships
            .iter()
            .map(|r| ModelRelationship {
                id: String::new(),
                name: r.name.clone(),
                from_table: r.from_table.clone(),
                from_column: r.from_column.clone(),
                to_table: r.to_table.clone(),
                to_column: r.to_column.clone(),
                is_active: r.is_active,
                cross_filtering: r.cross_filtering.clone(),
                from_cardinality: if r.from_cardinality > r.to_cardinality && r.to_cardinality > 0 {
                    "Many".into()
                } else {
                    "Unknown".into()
                },
                to_cardinality: "One".into(),
            })
            .collect()
    } else {
        vec![]
    };

    // Helper lookup maps
    let table_rows: HashMap<String, u64> = vertipaq
        .map(|v| {
            v.tables
                .iter()
                .map(|t| (t.table_name.to_ascii_lowercase(), t.row_count))
                .collect()
        })
        .unwrap_or_default();

    let col_dtype: HashMap<(String, String), String> = columns
        .iter()
        .map(|c| {
            (
                (c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()),
                c.data_type.to_ascii_lowercase(),
            )
        })
        .collect();

    let hidden_tables: HashSet<String> = tables
        .iter()
        .filter(|t| t.is_hidden)
        .map(|t| t.name.to_ascii_lowercase())
        .collect();

    let private_tables: HashSet<String> = tables
        .iter()
        .filter(|t| t.is_private || is_auto_date_table(&t.name))
        .map(|t| t.name.to_ascii_lowercase())
        .collect();

    let calc_group_tables: HashSet<String> = schema
        .map(|s| {
            s.calculation_groups
                .iter()
                .map(|cg| cg.table_name.to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let measure_names_lower: HashSet<String> = measures
        .iter()
        .map(|m| m.name.to_ascii_lowercase())
        .collect();
    let measure_tbl_name: HashSet<(String, String)> = measures
        .iter()
        .map(|m| (m.table_name.to_ascii_lowercase(), m.name.to_ascii_lowercase()))
        .collect();
    let col_names_lower: HashSet<String> = columns
        .iter()
        .map(|c| c.name.to_ascii_lowercase())
        .collect();

    // =========================================================================
    // CATEGORY 1: PERFORMANCE (10 Rules)
    // =========================================================================

    // Rule 1: PERF_AUTO_DATETIME
    for t in &tables {
        if is_auto_date_table(&t.name) {
            findings.push(BpaFinding {
                rule_id: "PERF_AUTO_DATETIME".into(),
                rule_name: "Remove AutoDateTime hidden date tables".into(),
                category: "Performance".into(),
                severity: "warning".into(),
                object_type: "Table".into(),
                object_name: t.name.clone(),
                message: format!(
                    "Hidden AutoDateTime table '{}' adds memory and refresh overhead.",
                    t.name
                ),
                recommendation: "Disable Auto Date/Time in Power BI options and use a single shared Date dimension table.".into(),
            });
        }
    }

    if let Some(v) = vertipaq {
        // Rule 2: PERF_HIGH_CARD_FLOAT
        // Rule 3: PERF_HIGH_CARD_STRING
        // Rule 9: PERF_DATETIME_HIGH_CARD
        // Rule 10: PERF_HUGE_COLUMN_FOOTPRINT
        for c in &v.columns {
            let obj = format!("'{}'[{}]", c.table_name, c.column_name);
            let dt = c.data_type.to_ascii_lowercase();
            if (dt == "double" || dt == "float")
                && (c.cardinality > 10_000 || c.total_size_bytes > 5 * 1024 * 1024)
            {
                findings.push(BpaFinding {
                    rule_id: "PERF_HIGH_CARD_FLOAT".into(),
                    rule_name: "Avoid high-cardinality floating-point columns".into(),
                    category: "Performance".into(),
                    severity: "error".into(),
                    object_type: "Column".into(),
                    object_name: obj.clone(),
                    message: format!(
                        "Floating-point column has {} distinct values ({:.1} MB) and compresses poorly.",
                        c.cardinality,
                        c.total_size_bytes as f64 / 1_048_576.0
                    ),
                    recommendation: "Convert to Fixed Decimal (Currency) or round to required precision in Power Query / Warehouse.".into(),
                });
            }
            if dt == "string"
                && (c.cardinality > 50_000 || c.dictionary_size_bytes > 10 * 1024 * 1024)
            {
                findings.push(BpaFinding {
                    rule_id: "PERF_HIGH_CARD_STRING".into(),
                    rule_name: "High-cardinality string column".into(),
                    category: "Performance".into(),
                    severity: "warning".into(),
                    object_type: "Column".into(),
                    object_name: obj.clone(),
                    message: format!(
                        "String column has {} unique values (dictionary {:.1} MB).",
                        c.cardinality,
                        c.dictionary_size_bytes as f64 / 1_048_576.0
                    ),
                    recommendation: "Remove unused GUID/description/concatenated columns or replace with surrogate integer keys.".into(),
                });
            }
            if dt == "datetime" && c.cardinality > 5_000 {
                findings.push(BpaFinding {
                    rule_id: "PERF_DATETIME_HIGH_CARD".into(),
                    rule_name: "Split Date and Time on high-cardinality DateTime columns".into(),
                    category: "Performance".into(),
                    severity: "warning".into(),
                    object_type: "Column".into(),
                    object_name: obj.clone(),
                    message: format!(
                        "DateTime column has {} distinct values (likely includes timestamps).",
                        c.cardinality
                    ),
                    recommendation: "Split into separate Date and Time columns to dramatically shrink dictionary & segment size.".into(),
                });
            }
            if v.summary.total_size_bytes > 5 * 1024 * 1024
                && c.pct_of_model >= 25.0
                && c.total_size_bytes > 5 * 1024 * 1024
            {
                findings.push(BpaFinding {
                    rule_id: "PERF_HUGE_COLUMN_FOOTPRINT".into(),
                    rule_name: "Single column dominates model memory".into(),
                    category: "Performance".into(),
                    severity: "warning".into(),
                    object_type: "Column".into(),
                    object_name: obj,
                    message: format!(
                        "Column accounts for {:.1}% of total model memory ({:.1} MB).",
                        c.pct_of_model,
                        c.total_size_bytes as f64 / 1_048_576.0
                    ),
                    recommendation: "Audit whether this column is required in visuals, reduce precision/cardinality, or move to drill-through.".into(),
                });
            }
        }

        // Rule 8: PERF_UNPARTITIONED_LARGE_TABLE
        for t in &v.tables {
            if t.row_count >= 5_000_000 && t.partitions_count <= 1 {
                findings.push(BpaFinding {
                    rule_id: "PERF_UNPARTITIONED_LARGE_TABLE".into(),
                    rule_name: "Partition large fact tables".into(),
                    category: "Performance".into(),
                    severity: "warning".into(),
                    object_type: "Table".into(),
                    object_name: t.table_name.clone(),
                    message: format!(
                        "Table has {} rows in a single partition.",
                        t.row_count
                    ),
                    recommendation: "Enable Incremental Refresh or date-range partitions to reduce refresh memory spikes and duration.".into(),
                });
            }
        }
    }

    // Rule 4: PERF_BIDIR_RELATIONSHIP & Rule 5: PERF_MANY_TO_MANY
    for r in &relationships {
        let rel_obj = format!(
            "'{}'[{}] -> '{}'[{}]",
            r.from_table, r.from_column, r.to_table, r.to_column
        );
        if r.cross_filtering.eq_ignore_ascii_case("BothDirections") {
            findings.push(BpaFinding {
                rule_id: "PERF_BIDIR_RELATIONSHIP".into(),
                rule_name: "Avoid bi-directional relationships".into(),
                category: "Performance".into(),
                severity: "warning".into(),
                object_type: "Relationship".into(),
                object_name: rel_obj.clone(),
                message: "Bi-directional cross-filtering degrades query performance and can introduce filter ambiguity.".into(),
                recommendation: "Switch to SingleDirection and use CROSSFILTER() selectively inside measures when required.".into(),
            });
        }
        if r.from_cardinality.eq_ignore_ascii_case("Many")
            && r.to_cardinality.eq_ignore_ascii_case("Many")
        {
            findings.push(BpaFinding {
                rule_id: "PERF_MANY_TO_MANY".into(),
                rule_name: "Avoid many-to-many relationships".into(),
                category: "Performance".into(),
                severity: "warning".into(),
                object_type: "Relationship".into(),
                object_name: rel_obj,
                message: "Many-to-many relationship requires expensive runtime cross-table evaluation.".into(),
                recommendation: "Introduce a shared bridge/dimension table with 1-to-many relationships where possible.".into(),
            });
        }
    }

    // Rule 6: PERF_CALC_COLUMN_LARGE_TABLE & Rule 7: PERF_MDX_ENABLED_KEY_OR_HIDDEN
    for c in &columns {
        if private_tables.contains(&c.table_name.to_ascii_lowercase()) {
            continue;
        }
        let obj = format!("'{}'[{}]", c.table_name, c.name);
        if c.column_type.eq_ignore_ascii_case("Calculated") {
            let rows = table_rows
                .get(&c.table_name.to_ascii_lowercase())
                .copied()
                .unwrap_or(0);
            if rows >= 100_000 || vertipaq.map(|v| v.summary.max_table_rows == 0).unwrap_or(true) {
                findings.push(BpaFinding {
                    rule_id: "PERF_CALC_COLUMN_LARGE_TABLE".into(),
                    rule_name: "Avoid DAX calculated columns on fact/data tables".into(),
                    category: "Performance".into(),
                    severity: if rows >= 100_000 { "warning" } else { "info" }.into(),
                    object_type: "Column".into(),
                    object_name: obj.clone(),
                    message: if rows > 0 {
                        format!(
                            "DAX calculated column on {} rows is not optimally compressed by VertiPaq.",
                            rows
                        )
                    } else {
                        "DAX calculated column materializes at refresh time with sub-optimal compression (row count unavailable offline).".into()
                    },
                    recommendation: "Move the calculation upstream to SQL / Warehouse / Power Query or convert to a DAX measure.".into(),
                });
            }
        }
        if c.is_available_in_mdx && (c.is_hidden || c.is_key || looks_like_key_column(&c.name)) {
            findings.push(BpaFinding {
                rule_id: "PERF_MDX_ENABLED_KEY_OR_HIDDEN".into(),
                rule_name: "Set IsAvailableInMDX = false on hidden/key columns".into(),
                category: "Performance".into(),
                severity: "info".into(),
                object_type: "Column".into(),
                object_name: obj,
                message: "Attribute hierarchy is built for a hidden or key column that will not be sliced in Excel PivotTables.".into(),
                recommendation: "Set IsAvailableInMDX = false to eliminate unnecessary attribute hierarchy memory and speed up refresh.".into(),
            });
        }
    }

    // =========================================================================
    // CATEGORY 2: DAX EXPRESSIONS (10 Rules)
    // =========================================================================
    for m in &measures {
        let obj = format!("'{}'[{}]", m.table_name, m.name);
        let trimmed_expr = m.expression.trim();

        // Rule 20: DAX_EMPTY_MEASURE_EXPR
        if trimmed_expr.is_empty() {
            findings.push(BpaFinding {
                rule_id: "DAX_EMPTY_MEASURE_EXPR".into(),
                rule_name: "Measure has empty DAX expression".into(),
                category: "DAX Expressions".into(),
                severity: "error".into(),
                object_type: "Measure".into(),
                object_name: obj,
                message: "Measure expression is blank or whitespace-only.".into(),
                recommendation: "Provide a valid DAX expression or remove the unused placeholder measure.".into(),
            });
            continue;
        }

        let stripped = strip_dax_comments_and_literals(&m.expression);
        let upper = stripped.to_ascii_uppercase();

        // Rule 11: DAX_USE_DIVIDE
        if stripped.contains('/') {
            findings.push(BpaFinding {
                rule_id: "DAX_USE_DIVIDE".into(),
                rule_name: "Use DIVIDE() instead of '/' operator".into(),
                category: "DAX Expressions".into(),
                severity: "warning".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "Raw '/' division operator can return Infinity/NaN on zero denominators and skips safe-blank optimization.".into(),
                recommendation: "Replace `a / b` with `DIVIDE(a, b)` for safe divide-by-zero handling and better query plans.".into(),
            });
        }

        // Rule 12: DAX_FILTER_TABLE_IN_CALCULATE
        if contains_filter_table_in_calculate(&m.expression) {
            findings.push(BpaFinding {
                rule_id: "DAX_FILTER_TABLE_IN_CALCULATE".into(),
                rule_name: "Avoid FILTER(Table, ...) inside CALCULATE".into(),
                category: "DAX Expressions".into(),
                severity: "error".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "Filtering an entire table inside CALCULATE materializes all columns and prevents optimal Storage Engine scans.".into(),
                recommendation: "Filter specific columns directly (`CALCULATE([M], 'T'[Col] = x)`) or wrap with `KEEPFILTERS(VALUES('T'[Col]))`.".into(),
            });
        }

        // Rule 13: DAX_AVOID_IFERROR
        if contains_dax_func(&upper, "IFERROR") || contains_dax_func(&upper, "ISERROR") {
            findings.push(BpaFinding {
                rule_id: "DAX_AVOID_IFERROR".into(),
                rule_name: "Avoid IFERROR / ISERROR in DAX measures".into(),
                category: "DAX Expressions".into(),
                severity: "warning".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "IFERROR / ISERROR forces row-by-row Formula Engine evaluation and breaks SE query fusion.".into(),
                recommendation: "Prevent errors proactively using DIVIDE(), COALESCE(), or explicit BLANK() guards.".into(),
            });
        }

        // Rule 14: DAX_QUALIFIED_MEASURE_REF & Rule 15: DAX_UNQUALIFIED_COLUMN_REF
        let refs = extract_dax_references_detailed(&m.expression);
        let mut flagged_qual_meas = false;
        let mut flagged_unqual_col = false;
        for (tbl_opt, ident) in &refs {
            let ident_low = ident.to_ascii_lowercase();
            if let Some(tbl) = tbl_opt {
                if !flagged_qual_meas
                    && measure_tbl_name.contains(&(tbl.to_ascii_lowercase(), ident_low.clone()))
                {
                    flagged_qual_meas = true;
                    findings.push(BpaFinding {
                        rule_id: "DAX_QUALIFIED_MEASURE_REF".into(),
                        rule_name: "Do not table-qualify measure references".into(),
                        category: "DAX Expressions".into(),
                        severity: "info".into(),
                        object_type: "Measure".into(),
                        object_name: obj.clone(),
                        message: format!(
                            "References measure `'{}'[{}]` with a table name prefix.",
                            tbl, ident
                        ),
                        recommendation: format!(
                            "Reference measures without a table prefix (`[{}]`) so measures and columns stay visually distinct.",
                            ident
                        ),
                    });
                }
            } else if !flagged_unqual_col
                && !measure_names_lower.contains(&ident_low)
                && col_names_lower.contains(&ident_low)
            {
                flagged_unqual_col = true;
                findings.push(BpaFinding {
                    rule_id: "DAX_UNQUALIFIED_COLUMN_REF".into(),
                    rule_name: "Always fully qualify column references".into(),
                    category: "DAX Expressions".into(),
                    severity: "warning".into(),
                    object_type: "Measure".into(),
                    object_name: obj.clone(),
                    message: format!(
                        "Column `[{}]` is referenced without its table name.",
                        ident
                    ),
                    recommendation: format!(
                        "Qualify column references as `'TableName'[{}]` to avoid ambiguity with measures.",
                        ident
                    ),
                });
            }
        }

        // Rule 16: DAX_COUNTROWS_VALUES
        let compact_upper: String = upper.chars().filter(|c| !c.is_whitespace()).collect();
        if compact_upper.contains("COUNTROWS(VALUES(")
            || compact_upper.contains("COUNTROWS(DISTINCT(")
        {
            findings.push(BpaFinding {
                rule_id: "DAX_COUNTROWS_VALUES".into(),
                rule_name: "Use DISTINCTCOUNT instead of COUNTROWS(VALUES(...))".into(),
                category: "DAX Expressions".into(),
                severity: "info".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "COUNTROWS(VALUES(...)) / COUNTROWS(DISTINCT(...)) can usually be simplified to DISTINCTCOUNT().".into(),
                recommendation: "Use DISTINCTCOUNT('Table'[Column]) (or DISTINCTCOUNTNOBLANK) for clearer intent and SE optimization.".into(),
            });
        }

        // Rule 17: DAX_IF_BLANK — specifically check IF(..., ..., BLANK()) rather than unrelated BLANK() in DIVIDE/SWITCH
        if contains_if_with_blank_else(&upper) {
            findings.push(BpaFinding {
                rule_id: "DAX_IF_BLANK".into(),
                rule_name: "Omit redundant BLANK() third argument in IF()".into(),
                category: "DAX Expressions".into(),
                severity: "info".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "IF(condition, value, BLANK()) specifies BLANK() explicitly even though it is the default.".into(),
                recommendation: "Simplify to IF(condition, value).".into(),
            });
        }

        // Rule 18: DAX_USE_SELECTEDVALUE
        if contains_dax_func(&upper, "HASONEVALUE") && contains_dax_func(&upper, "VALUES") {
            findings.push(BpaFinding {
                rule_id: "DAX_USE_SELECTEDVALUE".into(),
                rule_name: "Use SELECTEDVALUE() instead of IF(HASONEVALUE(...), VALUES(...))".into(),
                category: "DAX Expressions".into(),
                severity: "info".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "Legacy HASONEVALUE + VALUES pattern detected.".into(),
                recommendation: "Replace with SELECTEDVALUE('Table'[Column], alternateResult) for cleaner and faster DAX.".into(),
            });
        }

        // Rule 19: DAX_USE_TREATAS
        if contains_dax_func(&upper, "INTERSECT") && contains_dax_func(&upper, "VALUES") {
            findings.push(BpaFinding {
                rule_id: "DAX_USE_TREATAS".into(),
                rule_name: "Prefer TREATAS() over INTERSECT(VALUES(...))".into(),
                category: "DAX Expressions".into(),
                severity: "info".into(),
                object_type: "Measure".into(),
                object_name: obj,
                message: "INTERSECT(VALUES(...), ...) is generally slower than TREATAS for virtual relationships.".into(),
                recommendation: "Use TREATAS(VALUES('Source'[Key]), 'Target'[Key]) inside CALCULATE.".into(),
            });
        }
    }

    // =========================================================================
    // CATEGORY 3: FORMATTING & UX (7 Rules)
    // =========================================================================
    let fk_cols: HashSet<(String, String)> = relationships
        .iter()
        .map(|r| (r.from_table.to_ascii_lowercase(), r.from_column.to_ascii_lowercase()))
        .collect();

    for c in &columns {
        if private_tables.contains(&c.table_name.to_ascii_lowercase()) {
            continue;
        }
        let obj = format!("'{}'[{}]", c.table_name, c.name);
        let is_fk = fk_cols.contains(&(c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()));

        // Rule 21: FMT_VISIBLE_KEY_COLUMN
        if !c.is_hidden
            && !hidden_tables.contains(&c.table_name.to_ascii_lowercase())
            && (is_fk || looks_like_key_column(&c.name))
        {
            findings.push(BpaFinding {
                rule_id: "FMT_VISIBLE_KEY_COLUMN".into(),
                rule_name: "Hide foreign-key and surrogate ID columns".into(),
                category: "Formatting & UX".into(),
                severity: "warning".into(),
                object_type: "Column".into(),
                object_name: obj.clone(),
                message: "Key / ID column is visible to report authors in the field list.".into(),
                recommendation: "Hide key/foreign-key columns so users slice by descriptive attributes and aggregate with explicit measures.".into(),
            });
        }

        // Rule 22: FMT_NUMERIC_KEY_SUMMARIZE
        let dt = c.data_type.to_ascii_lowercase();
        let is_numeric = matches!(dt.as_str(), "int64" | "double" | "decimal");
        let is_non_summable_name = looks_like_key_column(&c.name) || looks_like_year_or_code(&c.name);
        // When full schema metadata is present, "Default" on numeric columns auto-summarizes via SUM in Power BI!
        let sum_by_bad = if schema.is_some() {
            !c.summarize_by.is_empty() && !c.summarize_by.eq_ignore_ascii_case("None")
        } else {
            !c.summarize_by.is_empty()
                && !c.summarize_by.eq_ignore_ascii_case("None")
                && !c.summarize_by.eq_ignore_ascii_case("Default")
        };
        if is_numeric && is_non_summable_name && sum_by_bad {
            findings.push(BpaFinding {
                rule_id: "FMT_NUMERIC_KEY_SUMMARIZE".into(),
                rule_name: "Disable default summarization on numeric keys / years".into(),
                category: "Formatting & UX".into(),
                severity: "warning".into(),
                object_type: "Column".into(),
                object_name: obj.clone(),
                message: format!(
                    "Numeric key/year/code column has SummarizeBy = '{}'.",
                    c.summarize_by
                ),
                recommendation: "Set SummarizeBy = None so dragging this field into visuals does not sum IDs or calendar years.".into(),
            });
        }

        // Rule 26: FMT_HIDDEN_TABLE_VISIBLE_COLS
        if hidden_tables.contains(&c.table_name.to_ascii_lowercase()) && !c.is_hidden {
            findings.push(BpaFinding {
                rule_id: "FMT_HIDDEN_TABLE_VISIBLE_COLS".into(),
                rule_name: "Hide columns inside hidden tables".into(),
                category: "Formatting & UX".into(),
                severity: "info".into(),
                object_type: "Column".into(),
                object_name: obj.clone(),
                message: "Column is marked visible even though its parent table is hidden.".into(),
                recommendation: "Mark columns hidden for consistency with the hidden parent table.".into(),
            });
        }

        // Rule 27 (columns): FMT_WHITESPACE_OBJECT_NAME
        if c.name != c.name.trim() {
            findings.push(BpaFinding {
                rule_id: "FMT_WHITESPACE_OBJECT_NAME".into(),
                rule_name: "Remove leading/trailing whitespace in object names".into(),
                category: "Formatting & UX".into(),
                severity: "warning".into(),
                object_type: "Column".into(),
                object_name: obj,
                message: "Column name has leading or trailing whitespace.".into(),
                recommendation: "Trim whitespace from the column name to prevent subtle DAX/M lookup bugs.".into(),
            });
        }
    }

    for m in &measures {
        let obj = format!("'{}'[{}]", m.table_name, m.name);
        // Rule 23: FMT_MISSING_MEASURE_FORMAT
        if !m.is_hidden && m.format_string.trim().is_empty() {
            findings.push(BpaFinding {
                rule_id: "FMT_MISSING_MEASURE_FORMAT".into(),
                rule_name: "Provide FormatString on visible measures".into(),
                category: "Formatting & UX".into(),
                severity: "info".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "Visible measure has no explicit FormatString.".into(),
                recommendation: "Set a standard FormatString (e.g. `#,0`, `$#,0`, `0.0%`) for consistent visuals.".into(),
            });
        }
        // Rule 24: FMT_MISSING_MEASURE_DESC
        if !m.is_hidden && m.description.trim().is_empty() {
            findings.push(BpaFinding {
                rule_id: "FMT_MISSING_MEASURE_DESC".into(),
                rule_name: "Document visible measures with descriptions".into(),
                category: "Formatting & UX".into(),
                severity: "info".into(),
                object_type: "Measure".into(),
                object_name: obj.clone(),
                message: "Visible measure is missing a Description tooltip.".into(),
                recommendation: "Add a clear business definition in Description so self-service users and AI Copilot understand the KPI.".into(),
            });
        }
        // Rule 27 (measures): FMT_WHITESPACE_OBJECT_NAME
        if m.name != m.name.trim() {
            findings.push(BpaFinding {
                rule_id: "FMT_WHITESPACE_OBJECT_NAME".into(),
                rule_name: "Remove leading/trailing whitespace in object names".into(),
                category: "Formatting & UX".into(),
                severity: "warning".into(),
                object_type: "Measure".into(),
                object_name: obj,
                message: "Measure name has leading or trailing whitespace.".into(),
                recommendation: "Trim whitespace from the measure name.".into(),
            });
        }
    }

    for t in &tables {
        if t.is_private || is_auto_date_table(&t.name) {
            continue;
        }
        // Rule 25: FMT_MISSING_TABLE_DESC
        if !t.is_hidden && t.description.trim().is_empty() && schema.is_some() {
            findings.push(BpaFinding {
                rule_id: "FMT_MISSING_TABLE_DESC".into(),
                rule_name: "Document visible tables with descriptions".into(),
                category: "Formatting & UX".into(),
                severity: "info".into(),
                object_type: "Table".into(),
                object_name: t.name.clone(),
                message: "Visible table has no Description.".into(),
                recommendation: "Add a brief table grain and business purpose in the table Description.".into(),
            });
        }
        // Rule 27 (tables): FMT_WHITESPACE_OBJECT_NAME
        if t.name != t.name.trim() {
            findings.push(BpaFinding {
                rule_id: "FMT_WHITESPACE_OBJECT_NAME".into(),
                rule_name: "Remove leading/trailing whitespace in object names".into(),
                category: "Formatting & UX".into(),
                severity: "warning".into(),
                object_type: "Table".into(),
                object_name: t.name.clone(),
                message: "Table name has leading or trailing whitespace.".into(),
                recommendation: "Trim whitespace from the table name.".into(),
            });
        }
    }

    // =========================================================================
    // CATEGORY 4: MAINTENANCE & GOVERNANCE (5 Rules)
    // =========================================================================

    // Rule 28: MAINT_EMPTY_TABLE
    if let Some(v) = vertipaq {
        if v.summary.max_table_rows > 0 {
            for t in &v.tables {
                if t.row_count == 0
                    && !is_auto_date_table(&t.table_name)
                    && !calc_group_tables.contains(&t.table_name.to_ascii_lowercase())
                {
                    let has_measures = measures
                        .iter()
                        .any(|m| m.table_name.eq_ignore_ascii_case(&t.table_name));
                    if !has_measures {
                        findings.push(BpaFinding {
                            rule_id: "MAINT_EMPTY_TABLE".into(),
                            rule_name: "Remove empty 0-row tables".into(),
                            category: "Maintenance".into(),
                            severity: "info".into(),
                            object_type: "Table".into(),
                            object_name: t.table_name.clone(),
                            message: "Table contains 0 rows and no measures.".into(),
                            recommendation: "Verify whether the source query returned no data or remove the unused staging table.".into(),
                        });
                    }
                }
            }
        }
    }

    // Rule 29: MAINT_DISCONNECTED_TABLE
    let mut connected_tables: HashSet<String> = HashSet::new();
    for r in &relationships {
        connected_tables.insert(r.from_table.to_ascii_lowercase());
        connected_tables.insert(r.to_table.to_ascii_lowercase());
    }
    if !relationships.is_empty() {
        for t in &tables {
            let tl = t.name.to_ascii_lowercase();
            if t.is_private
                || is_auto_date_table(&t.name)
                || calc_group_tables.contains(&tl)
                || connected_tables.contains(&tl)
            {
                continue;
            }
            let col_cnt = columns
                .iter()
                .filter(|c| c.table_name.eq_ignore_ascii_case(&t.name))
                .count();
            let meas_cnt = measures
                .iter()
                .filter(|m| m.table_name.eq_ignore_ascii_case(&t.name))
                .count();
            // Skip pure measure tables (<= 1 dummy column + measures)
            if meas_cnt > 0 && col_cnt <= 1 {
                continue;
            }
            findings.push(BpaFinding {
                rule_id: "MAINT_DISCONNECTED_TABLE".into(),
                rule_name: "Disconnected table has no relationships".into(),
                category: "Maintenance".into(),
                severity: "info".into(),
                object_type: "Table".into(),
                object_name: t.name.clone(),
                message: "Table does not participate in any model relationship.".into(),
                recommendation: "Confirm this is an intentional parameter/slicer table, otherwise relate it or remove it.".into(),
            });
        }
    }

    // Rule 30: MAINT_INACTIVE_RELATIONSHIP
    for r in &relationships {
        if !r.is_active {
            findings.push(BpaFinding {
                rule_id: "MAINT_INACTIVE_RELATIONSHIP".into(),
                rule_name: "Audit inactive relationships".into(),
                category: "Maintenance".into(),
                severity: "info".into(),
                object_type: "Relationship".into(),
                object_name: format!(
                    "'{}'[{}] -> '{}'[{}]",
                    r.from_table, r.from_column, r.to_table, r.to_column
                ),
                message: "Relationship is inactive.".into(),
                recommendation: "Ensure USERELATIONSHIP() references this relationship in DAX, otherwise remove it to reduce model clutter.".into(),
            });
        }
    }

    // Rule 31: MAINT_RI_VIOLATIONS
    if let Some(v) = vertipaq {
        for r in &v.relationships {
            if r.missing_keys > 0 || r.invalid_rows > 0 {
                findings.push(BpaFinding {
                    rule_id: "MAINT_RI_VIOLATIONS".into(),
                    rule_name: "Fix Referential Integrity violations".into(),
                    category: "Maintenance".into(),
                    severity: "error".into(),
                    object_type: "Relationship".into(),
                    object_name: format!(
                        "'{}'[{}] -> '{}'[{}]",
                        r.from_table, r.from_column, r.to_table, r.to_column
                    ),
                    message: format!(
                        "Relationship has {} missing keys / {} invalid rows (produces blank dimension rows).",
                        r.missing_keys, r.invalid_rows
                    ),
                    recommendation: "Add an 'Unknown' surrogate key member in the dimension table or fix orphan foreign keys in ETL.".into(),
                });
            }
        }
    }

    // Rule 32: MAINT_DUPLICATE_MEASURE_EXPR (M13: preserve string literals verbatim while normalizing code & stripping comments)
    let mut expr_groups: HashMap<String, Vec<String>> = HashMap::new();
    for m in &measures {
        let code_norm = normalize_dax_for_duplicate_check(&m.expression);
        if code_norm.len() >= 12 {
            expr_groups
                .entry(code_norm)
                .or_default()
                .push(format!("'{}'[{}]", m.table_name, m.name));
        }
    }
    for (_, group) in expr_groups {
        if group.len() > 1 {
            findings.push(BpaFinding {
                rule_id: "MAINT_DUPLICATE_MEASURE_EXPR".into(),
                rule_name: "Consolidate duplicate measure expressions".into(),
                category: "Maintenance".into(),
                severity: "warning".into(),
                object_type: "Measure".into(),
                object_name: group.join(", "),
                message: format!(
                    "{} measures share the exact same DAX expression.",
                    group.len()
                ),
                recommendation: "Consolidate duplicate logic into one canonical base measure and reference it downstream.".into(),
            });
        }
    }

    // =========================================================================
    // CATEGORY 5: ERROR PREVENTION (4 Rules)
    // =========================================================================

    // Rule 33: ERR_FLOAT_IN_RELATIONSHIP & Rule 34: ERR_REL_DATATYPE_MISMATCH
    for r in &relationships {
        let rel_obj = format!(
            "'{}'[{}] -> '{}'[{}]",
            r.from_table, r.from_column, r.to_table, r.to_column
        );
        let from_dt = col_dtype
            .get(&(r.from_table.to_ascii_lowercase(), r.from_column.to_ascii_lowercase()))
            .cloned()
            .unwrap_or_default();
        let to_dt = col_dtype
            .get(&(r.to_table.to_ascii_lowercase(), r.to_column.to_ascii_lowercase()))
            .cloned()
            .unwrap_or_default();

        if from_dt == "double" || to_dt == "double" {
            findings.push(BpaFinding {
                rule_id: "ERR_FLOAT_IN_RELATIONSHIP".into(),
                rule_name: "Do not use floating-point columns in relationships".into(),
                category: "Error Prevention".into(),
                severity: "error".into(),
                object_type: "Relationship".into(),
                object_name: rel_obj.clone(),
                message: format!(
                    "Relationship joins on floating-point type ({} -> {}), risking precision mismatch joins.",
                    from_dt, to_dt
                ),
                recommendation: "Use Int64 or String surrogate keys for all relationship joins.".into(),
            });
        }
        if !from_dt.is_empty()
            && !to_dt.is_empty()
            && from_dt != "variant"
            && to_dt != "variant"
            && from_dt != to_dt
        {
            findings.push(BpaFinding {
                rule_id: "ERR_REL_DATATYPE_MISMATCH".into(),
                rule_name: "Relationship columns have mismatched data types".into(),
                category: "Error Prevention".into(),
                severity: "error".into(),
                object_type: "Relationship".into(),
                object_name: rel_obj,
                message: format!(
                    "Relationship joins '{}' to '{}' — implicit coercion hurts performance and can fail to match keys.",
                    from_dt, to_dt
                ),
                recommendation: "Align both relationship columns to the exact same data type (prefer Int64).".into(),
            });
        }
    }

    // Rule 35: ERR_BROKEN_DISPLAY_FOLDER
    for m in &measures {
        if is_broken_display_folder(&m.display_folder) {
            findings.push(BpaFinding {
                rule_id: "ERR_BROKEN_DISPLAY_FOLDER".into(),
                rule_name: "Fix malformed DisplayFolder path".into(),
                category: "Error Prevention".into(),
                severity: "warning".into(),
                object_type: "Measure".into(),
                object_name: format!("'{}'[{}]", m.table_name, m.name),
                message: format!("DisplayFolder '{}' has leading/trailing or empty backslash segments.", m.display_folder),
                recommendation: "Use clean folder paths like `Finance\\Margin` without leading/trailing backslashes.".into(),
            });
        }
    }
    for c in &columns {
        if is_broken_display_folder(&c.display_folder) {
            findings.push(BpaFinding {
                rule_id: "ERR_BROKEN_DISPLAY_FOLDER".into(),
                rule_name: "Fix malformed DisplayFolder path".into(),
                category: "Error Prevention".into(),
                severity: "warning".into(),
                object_type: "Column".into(),
                object_name: format!("'{}'[{}]", c.table_name, c.name),
                message: format!("DisplayFolder '{}' has leading/trailing or empty backslash segments.", c.display_folder),
                recommendation: "Use clean folder paths like `Dates\\Fiscal` without leading/trailing backslashes.".into(),
            });
        }
    }

    // Rule 36: ERR_WHOLE_TABLE_NO_COLUMNS
    for t in &tables {
        if t.is_private || is_auto_date_table(&t.name) {
            continue;
        }
        let col_cnt = columns
            .iter()
            .filter(|c| c.table_name.eq_ignore_ascii_case(&t.name))
            .count();
        let meas_cnt = measures
            .iter()
            .filter(|m| m.table_name.eq_ignore_ascii_case(&t.name))
            .count();
        if col_cnt == 0 && meas_cnt == 0 {
            findings.push(BpaFinding {
                rule_id: "ERR_WHOLE_TABLE_NO_COLUMNS".into(),
                rule_name: "Table has no columns or measures".into(),
                category: "Error Prevention".into(),
                severity: "error".into(),
                object_type: "Table".into(),
                object_name: t.name.clone(),
                message: "Table defines zero columns and zero measures.".into(),
                recommendation: "Verify the table partition/schema definition or remove the orphaned table.".into(),
            });
        }
    }

    // Sort deterministically: Error -> Warning -> Info, then rule_id, then object_name
    findings.sort_by(|a, b| {
        severity_rank(&b.severity)
            .cmp(&severity_rank(&a.severity))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
            .then_with(|| a.object_name.cmp(&b.object_name))
    });

    // Compute true model health score & totals over ALL findings BEFORE applying display filter
    let mut full_rule_map: HashMap<String, BpaRuleSummary> = HashMap::new();
    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    let mut info_count = 0usize;

    for f in &findings {
        match f.severity.as_str() {
            "error" => error_count += 1,
            "warning" => warning_count += 1,
            _ => info_count += 1,
        }
        full_rule_map
            .entry(f.rule_id.clone())
            .and_modify(|e| e.count += 1)
            .or_insert_with(|| BpaRuleSummary {
                rule_id: f.rule_id.clone(),
                rule_name: f.rule_name.clone(),
                category: f.category.clone(),
                severity: f.severity.clone(),
                count: 1,
            });
    }

    let mut penalty: i32 = 0;
    for r in full_rule_map.values() {
        let base = match r.severity.as_str() {
            "error" => 10 + (r.count.min(4) as i32),
            "warning" => 3 + (r.count.min(3) as i32),
            _ => 1,
        };
        penalty += base;
    }
    let health_score = (100 - penalty).clamp(0, 100) as u8;

    // Apply optional min_severity display filter AFTER computing true model health & counts
    if let Some(min_sev) = min_severity.map(|s| s.trim().to_ascii_lowercase()) {
        if let Some(min_rank) = parse_severity_rank(&min_sev) {
            findings.retain(|f| severity_rank(&f.severity) >= min_rank);
        }
    }

    let mut rule_map: HashMap<String, BpaRuleSummary> = HashMap::new();
    for f in &findings {
        rule_map
            .entry(f.rule_id.clone())
            .and_modify(|e| e.count += 1)
            .or_insert_with(|| BpaRuleSummary {
                rule_id: f.rule_id.clone(),
                rule_name: f.rule_name.clone(),
                category: f.category.clone(),
                severity: f.severity.clone(),
                count: 1,
            });
    }

    let mut rules_summary: Vec<BpaRuleSummary> = rule_map.into_values().collect();
    rules_summary.sort_by(|a, b| {
        severity_rank(&b.severity)
            .cmp(&severity_rank(&a.severity))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.rule_id.cmp(&b.rule_id))
    });

    BpaReport {
        model_name,
        source_kind: source_kind.to_string(),
        analyzed_at_utc: chrono::Utc::now().to_rfc3339(),
        health_score,
        total_rules_evaluated: TOTAL_BPA_RULES,
        error_count,
        warning_count,
        info_count,
        rules_summary,
        findings,
    }
}

/// Validate a severity threshold string (`error` | `warning` | `info`).
pub fn validate_severity(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "error" | "high" => Ok("error".to_string()),
        "warning" | "warn" | "medium" => Ok("warning".to_string()),
        "info" | "low" => Ok("info".to_string()),
        other => Err(format!(
            "Invalid BPA severity '{}'. Allowed values: error, warning, info.",
            other
        )),
    }
}

/// Returns true if the BPA report contains any finding (pre-filter) at or above `fail_on` severity (`error` | `warning` | `info`).
pub fn exceeds_fail_threshold(report: &BpaReport, fail_on: &str) -> Result<bool, String> {
    let norm = validate_severity(fail_on)?;
    Ok(match norm.as_str() {
        "error" => report.error_count > 0,
        "warning" => report.error_count > 0 || report.warning_count > 0,
        "info" => report.error_count > 0 || report.warning_count > 0 || report.info_count > 0,
        _ => false,
    })
}

/// Normalize a DAX expression for duplicate detection while preserving string literals (`"..."`)
/// verbatim (case and whitespace inside string literals are kept intact; comments and outer
/// whitespace/casing differences are normalized — M13).
fn normalize_dax_for_duplicate_check(expr: &str) -> String {
    let bytes = expr.as_bytes();
    let mut out = String::with_capacity(expr.len());
    let mut i = 0usize;
    let mut pending_space = false;
    while i < bytes.len() {
        let b = bytes[i];
        // Double-quoted DAX string literal: preserve verbatim including escaped ""
        if b == b'"' {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push('"');
            i += 1;
            while i < bytes.len() {
                let ch = expr[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                if ch == '"' {
                    if i < bytes.len() && bytes[i] == b'"' {
                        out.push('"');
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            continue;
        }
        // Single-quoted table identifier `'Table Name'`: normalize outer case, keep content
        if b == b'\'' {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push('\'');
            i += 1;
            while i < bytes.len() {
                let ch = expr[i..].chars().next().unwrap();
                out.push(ch.to_ascii_lowercase());
                i += ch.len_utf8();
                if ch == '\'' {
                    if i < bytes.len() && bytes[i] == b'\'' {
                        out.push('\'');
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            continue;
        }
        // Line comments: `--` or `//`
        if (b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-')
            || (b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/')
        {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            pending_space = true;
            continue;
        }
        // Block comment: `/* ... */`
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            pending_space = true;
            continue;
        }
        let ch = expr[i..].chars().next().unwrap();
        i += ch.len_utf8();
        if ch.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !out.is_empty() {
                out.push(' ');
            }
            pending_space = false;
            out.push(ch.to_ascii_lowercase());
        }
    }
    out.trim().to_string()
}

fn parse_severity_rank(s: &str) -> Option<u8> {
    match s {
        "error" | "high" => Some(3),
        "warning" | "warn" | "medium" => Some(2),
        "info" | "low" => Some(1),
        _ => None,
    }
}

fn severity_rank(s: &str) -> u8 {
    parse_severity_rank(s).unwrap_or(0)
}

fn is_auto_date_table(name: &str) -> bool {
    name.starts_with("LocalDateTable_") || name.starts_with("DateTableTemplate_")
}

/// Match real surrogate/foreign key column names without false-positiving on English words
/// like `Paid`, `AmountPaid`, `Valid`, `Void`, `Risk`, `Task`, `Disk`, `Turkey`, `Hockey`.
fn looks_like_key_column(name: &str) -> bool {
    let trimmed = name.trim();
    let low = trimmed.to_ascii_lowercase();
    if matches!(low.as_str(), "id" | "key" | "sk" | "guid" | "uuid") {
        return true;
    }
    if low.ends_with("_id")
        || low.ends_with(" id")
        || low.ends_with("-id")
        || low.ends_with("_key")
        || low.ends_with(" key")
        || low.ends_with("-key")
        || low.ends_with("_sk")
        || low.ends_with(" sk")
        || low.ends_with("_guid")
        || low.ends_with(" guid")
        || low.ends_with("_uuid")
    {
        return true;
    }
    // CamelCase / UPPER suffixes on original casing (`CustomerId`, `OrderID`, `ProductKey`, `DimSK`, `RowGuid`)
    for suffix in ["Id", "ID", "Key", "KEY", "SK", "Guid", "GUID", "Uuid", "UUID"] {
        if let Some(prefix) = trimmed.strip_suffix(suffix) {
            if let Some(prev) = prefix.chars().last() {
                if prev.is_ascii_lowercase() || prev.is_ascii_digit() {
                    return true;
                }
            }
        }
    }
    false
}

fn looks_like_year_or_code(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    low == "year"
        || low.ends_with("year")
        || low.ends_with("postcode")
        || low.ends_with("zipcode")
        || low.ends_with("zip")
        || low.ends_with("code")
}

fn is_broken_display_folder(df: &str) -> bool {
    let t = df.trim();
    if t.is_empty() {
        return false;
    }
    t.starts_with('\\') || t.ends_with('\\') || t.contains("\\\\")
}

fn contains_dax_func(upper_stripped: &str, func_name: &str) -> bool {
    let bytes = upper_stripped.as_bytes();
    let mut search_from = 0;
    while let Some(pos) = upper_stripped[search_from..].find(func_name) {
        let abs = search_from + pos;
        let end = abs + func_name.len();
        let preceded_by_ident = abs > 0
            && (bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        if !preceded_by_ident {
            let mut j = end;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                return true;
            }
        }
        search_from = end;
    }
    false
}

/// Checks if any `IF(cond, val, BLANK())` call explicitly passes `BLANK()` as its 3rd argument.
fn contains_if_with_blank_else(upper_stripped: &str) -> bool {
    let bytes = upper_stripped.as_bytes();
    let mut search_from = 0;
    while let Some(pos) = upper_stripped[search_from..].find("IF") {
        let abs = search_from + pos;
        let end = abs + 2;
        let preceded = abs > 0
            && (bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        if !preceded {
            let mut j = end;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                // Walk matching parens splitting top-level args inside this IF(...)
                if let Some(close_idx) = find_matching_paren(bytes, j) {
                    let inner = &upper_stripped[j + 1..close_idx];
                    let args = split_top_level_args(inner);
                    if args.len() == 3 {
                        let compact_arg3: String =
                            args[2].chars().filter(|c| !c.is_whitespace()).collect();
                        if compact_arg3 == "BLANK()" {
                            return true;
                        }
                    }
                }
            }
        }
        search_from = end;
    }
    false
}

fn find_matching_paren(bytes: &[u8], open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate().skip(open_idx) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_args(s: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                args.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(&s[start..]);
    args
}

/// Detects `FILTER('Table', ...)` or `FILTER(Table, ...)` directly inside a `CALCULATE(...)`
/// or `CALCULATETABLE(...)` filter argument, ignoring `FILTER(ALL/VALUES/KEEPFILTERS/...)`
/// and ignoring DAX `VAR` table variables.
fn contains_filter_table_in_calculate(expr: &str) -> bool {
    let stripped = strip_dax_comments_and_literals(expr);
    let upper = stripped.to_ascii_uppercase();

    // Collect DAX VAR names declared in this measure so `FILTER(_myVar, ...)` is not flagged
    let mut var_names: HashSet<String> = HashSet::new();
    let tokens: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| !s.is_empty())
        .collect();
    for w in tokens.windows(2) {
        if w[0] == "VAR" {
            var_names.insert(w[1].to_string());
        }
    }

    let bytes = upper.as_bytes();
    for calc_kw in ["CALCULATETABLE", "CALCULATE"] {
        let mut search_from = 0;
        while let Some(pos) = upper[search_from..].find(calc_kw) {
            let abs = search_from + pos;
            let end = abs + calc_kw.len();
            let preceded = abs > 0
                && (bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
            if !preceded {
                let mut j = end;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    if let Some(close_idx) = find_matching_paren(bytes, j) {
                        let inner = &upper[j + 1..close_idx];
                        let args = split_top_level_args(inner);
                        // Filter arguments are args[1..]
                        for f_arg in args.iter().skip(1) {
                            if has_bare_table_filter(f_arg, &var_names) {
                                return true;
                            }
                        }
                    }
                }
            }
            search_from = end;
        }
    }
    false
}

fn has_bare_table_filter(arg_upper: &str, var_names: &HashSet<String>) -> bool {
    let bytes = arg_upper.as_bytes();
    let mut search_from = 0;
    while let Some(pos) = arg_upper[search_from..].find("FILTER") {
        let abs = search_from + pos;
        let end = abs + 6;
        let preceded = abs > 0
            && (bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        if !preceded {
            let mut j = end;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                let after = arg_upper[j + 1..].trim_start();
                if after.starts_with("''") {
                    if after[2..].trim_start().starts_with(',') {
                        return true;
                    }
                } else {
                    let first_tok: String = after
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    let rest = after[first_tok.len()..].trim_start();
                    if !first_tok.is_empty()
                        && !var_names.contains(&first_tok)
                        && rest.starts_with(',')
                    {
                        return true;
                    }
                }
            }
        }
        search_from = end;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bpa_flags_performance_dax_formatting_and_error_prevention_rules() {
        let schema = ModelSchema {
            database_name: "Northwind".into(),
            tables: vec![
                ModelTable {
                    id: "t1".into(),
                    name: "Sales".into(),
                    description: String::new(),
                    is_hidden: false,
                    data_category: String::new(),
                    is_private: false,
                },
                ModelTable {
                    id: "t2".into(),
                    name: "LocalDateTable_1234".into(),
                    description: String::new(),
                    is_hidden: true,
                    data_category: "Time".into(),
                    is_private: true,
                },
            ],
            columns: vec![
                ModelColumn {
                    id: "c1".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "CustomerId".into(),
                    data_type: "double".into(),
                    column_type: "Data".into(),
                    expression: String::new(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: false,
                    is_key: true,
                    is_available_in_mdx: true,
                    summarize_by: "Sum".into(),
                    description: String::new(),
                },
                ModelColumn {
                    id: "c2".into(),
                    table_id: "t2".into(),
                    table_name: "LocalDateTable_1234".into(),
                    name: "Date".into(),
                    data_type: "datetime".into(),
                    column_type: "Data".into(),
                    expression: String::new(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: true,
                    is_key: true,
                    is_available_in_mdx: true,
                    summarize_by: "None".into(),
                    description: String::new(),
                },
            ],
            measures: vec![ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "Sales".into(),
                name: "Bad Margin".into(),
                expression: "IFERROR(CALCULATE(SUM('Sales'[Amount]), FILTER('Sales', 'Sales'[Qty] > 0)) / 100, 0)".into(),
                format_string: String::new(),
                display_folder: "\\Broken\\".into(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![ModelRelationship {
                id: "r1".into(),
                name: "Sales_Date".into(),
                from_table: "Sales".into(),
                from_column: "CustomerId".into(),
                to_table: "LocalDateTable_1234".into(),
                to_column: "Date".into(),
                is_active: false,
                cross_filtering: "BothDirections".into(),
                from_cardinality: "Many".into(),
                to_cardinality: "Many".into(),
            }],
            partitions: vec![],
            calculation_groups: vec![],
        };

        let report = run_bpa(Some(&schema), None, "tmdl", None);
        let ids: HashSet<&str> = report.findings.iter().map(|f| f.rule_id.as_str()).collect();
        assert!(ids.contains("PERF_AUTO_DATETIME"));
        assert!(ids.contains("PERF_BIDIR_RELATIONSHIP"));
        assert!(ids.contains("PERF_MANY_TO_MANY"));
        assert!(ids.contains("DAX_USE_DIVIDE"));
        assert!(ids.contains("DAX_FILTER_TABLE_IN_CALCULATE"));
        assert!(ids.contains("DAX_AVOID_IFERROR"));
        assert!(ids.contains("FMT_VISIBLE_KEY_COLUMN"));
        assert!(ids.contains("FMT_NUMERIC_KEY_SUMMARIZE"));
        assert!(ids.contains("ERR_FLOAT_IN_RELATIONSHIP"));
        assert!(ids.contains("ERR_REL_DATATYPE_MISMATCH"));
        assert!(ids.contains("ERR_BROKEN_DISPLAY_FOLDER"));
        assert!(report.health_score < 70);
        assert!(exceeds_fail_threshold(&report, "error").unwrap());
        assert!(exceeds_fail_threshold(&report, "critical").is_err());
        assert!(!looks_like_key_column("AmountPaid"));
        assert!(!looks_like_key_column("Valid"));
        assert!(!looks_like_key_column("Risk"));
        assert!(looks_like_key_column("CustomerId"));
        assert!(looks_like_key_column("customer_sk"));
    }

    #[test]
    fn bpa_does_not_false_positive_on_comments_or_filter_values() {
        let schema = ModelSchema {
            database_name: "Clean".into(),
            tables: vec![ModelTable {
                id: "t1".into(),
                name: "Sales".into(),
                description: "Order line facts".into(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![ModelColumn {
                id: "c1".into(),
                table_id: "t1".into(),
                table_name: "Sales".into(),
                name: "Amount".into(),
                data_type: "decimal".into(),
                column_type: "Data".into(),
                expression: String::new(),
                format_string: "$#,0".into(),
                display_folder: String::new(),
                is_hidden: false,
                is_key: false,
                is_available_in_mdx: true,
                summarize_by: "Sum".into(),
                description: "Net amount".into(),
            }],
            measures: vec![ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "Sales".into(),
                name: "Clean Revenue".into(),
                expression: "-- comment with / and IFERROR()\nCALCULATE(DIVIDE(SUM('Sales'[Amount]), 100), FILTER(VALUES('Sales'[Amount]), 'Sales'[Amount] > 0))".into(),
                format_string: "$#,0".into(),
                display_folder: "Finance".into(),
                is_hidden: false,
                description: "Clean measure".into(),
            }],
            relationships: vec![],
            partitions: vec![],
            calculation_groups: vec![],
        };

        let report = run_bpa(Some(&schema), None, "tmdl", None);
        assert_eq!(report.error_count, 0);
        assert_eq!(report.warning_count, 0);
        assert_eq!(report.health_score, 100);
    }

    #[test]
    fn bpa_duplicate_check_preserves_string_literals_and_offline_calc_col_is_info() {
        let schema = ModelSchema {
            database_name: "Strings".into(),
            tables: vec![ModelTable {
                id: "t1".into(),
                name: "Sales".into(),
                description: "Facts".into(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![
                ModelColumn {
                    id: "c1".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "Region".into(),
                    data_type: "string".into(),
                    column_type: "Data".into(),
                    expression: String::new(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: false,
                    is_key: false,
                    is_available_in_mdx: true,
                    summarize_by: "None".into(),
                    description: "Region".into(),
                },
                ModelColumn {
                    id: "c2".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "CalcFlag".into(),
                    data_type: "string".into(),
                    column_type: "Calculated".into(),
                    expression: "IF('Sales'[Region] = \"US\", \"Domestic\", \"Intl\")".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: false,
                    is_key: false,
                    is_available_in_mdx: true,
                    summarize_by: "None".into(),
                    description: "Calculated offline".into(),
                },
            ],
            measures: vec![
                ModelMeasure {
                    id: "m1".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "US Count".into(),
                    expression: "CALCULATE(COUNTROWS('Sales'), 'Sales'[Region] = \"US\")".into(),
                    format_string: "#,0".into(),
                    display_folder: "KPI".into(),
                    is_hidden: false,
                    description: "US".into(),
                },
                ModelMeasure {
                    id: "m2".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "EU Count".into(),
                    expression: "CALCULATE(COUNTROWS('Sales'), 'Sales'[Region] = \"EU\")".into(),
                    format_string: "#,0".into(),
                    display_folder: "KPI".into(),
                    is_hidden: false,
                    description: "EU".into(),
                },
            ],
            ..Default::default()
        };
        let rep = run_bpa(Some(&schema), None, "tmdl", None);
        assert!(
            !rep.findings.iter().any(|f| f.rule_id == "MAINT_DUPLICATE_MEASURE_EXPR"),
            "M13: Measures differing only in string literal \"US\" vs \"EU\" must NOT be flagged as duplicates!"
        );
        let calc_finding = rep
            .findings
            .iter()
            .find(|f| f.rule_id == "PERF_CALC_COLUMN_LARGE_TABLE")
            .expect("Expected offline calc column finding");
        assert_eq!(
            calc_finding.severity, "info",
            "M14: Offline calculated column without row stats should be info, not warning"
        );
    }
}
