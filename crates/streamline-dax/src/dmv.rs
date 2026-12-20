//! Semantic Model schema discovery via Analysis Services `$SYSTEM.TMSCHEMA_*` DMVs
//! plus readable TMDL/DAX object scripting (`script_table`, `script_measure`).

use crate::models::{
    ModelCalculationGroup, ModelCalculationItem, ModelColumn, ModelMeasure, ModelPartition,
    ModelRelationship, ModelSchema, ModelTable,
};
use crate::xml_parse::result_set_to_maps;
use crate::xmla_http::XmlaHttpClient;
use std::collections::HashMap;

/// Load the complete Semantic Model schema (tables, columns, measures, relationships,
/// partitions, and calculation groups) using standard `$SYSTEM.TMSCHEMA_*` DMVs.
pub async fn load_model_schema(client: &mut XmlaHttpClient) -> Result<ModelSchema, String> {
    let tables = query_tables(client).await?;
    let table_names: HashMap<String, String> = tables
        .iter()
        .map(|t| (t.id.clone(), t.name.clone()))
        .collect();

    let columns = query_columns(client, &table_names).await?;
    let col_lookup: HashMap<String, (String, String)> = columns
        .iter()
        .map(|c| (c.id.clone(), (c.table_name.clone(), c.name.clone())))
        .collect();

    let measures = query_measures(client, &table_names).await.unwrap_or_default();
    let relationships = query_relationships(client, &table_names, &col_lookup)
        .await
        .unwrap_or_default();
    let partitions = query_partitions(client, &table_names)
        .await
        .unwrap_or_default();
    let calculation_groups = query_calculation_groups(client, &table_names)
        .await
        .unwrap_or_default();

    Ok(ModelSchema {
        database_name: client.catalog.clone(),
        tables,
        columns,
        measures,
        relationships,
        partitions,
        calculation_groups,
    })
}

async fn query_dmv_maps(
    client: &mut XmlaHttpClient,
    dmv_sql: &str,
) -> Result<Vec<HashMap<String, String>>, String> {
    let sets = client.execute_statement(dmv_sql, 50_000).await?;
    Ok(sets.first().map(result_set_to_maps).unwrap_or_default())
}

async fn query_tables(client: &mut XmlaHttpClient) -> Result<Vec<ModelTable>, String> {
    let rows = query_dmv_maps(
        client,
        "SELECT [ID], [Name], [Description], [IsHidden], [DataCategory], [IsPrivate] FROM $SYSTEM.TMSCHEMA_TABLES",
    )
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let name = get_str(&r, "NAME");
        if name.is_empty() {
            continue;
        }
        out.push(ModelTable {
            id: get_str(&r, "ID"),
            name,
            description: get_str(&r, "DESCRIPTION"),
            is_hidden: get_bool(&r, "ISHIDDEN"),
            data_category: get_str(&r, "DATACATEGORY"),
            is_private: get_bool(&r, "ISPRIVATE"),
        });
    }
    out.sort_by_key(|a| a.name.to_ascii_lowercase());
    Ok(out)
}

async fn query_columns(
    client: &mut XmlaHttpClient,
    table_names: &HashMap<String, String>,
) -> Result<Vec<ModelColumn>, String> {
    let rows = match query_dmv_maps(
        client,
        "SELECT [ID], [TableID], [ExplicitName], [InferredName], [ExplicitDataType], [InferredDataType], [Type], [Expression], [FormatString], [DisplayFolder], [IsHidden], [IsKey], [IsAvailableInMDX], [SummarizeBy], [Description] FROM $SYSTEM.TMSCHEMA_COLUMNS",
    )
    .await
    {
        Ok(r) => r,
        Err(_) => query_dmv_maps(
            client,
            "SELECT [ID], [TableID], [ExplicitName], [InferredName], [ExplicitDataType], [InferredDataType], [Type], [Expression], [FormatString], [DisplayFolder], [IsHidden], [IsKey], [IsAvailableInMDX], [Description] FROM $SYSTEM.TMSCHEMA_COLUMNS",
        )
        .await?,
    };

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let col_type = map_column_type(&get_str(&r, "TYPE"));
        if col_type == "RowNumber" {
            continue;
        }
        let name = non_empty(&get_str(&r, "EXPLICITNAME"), &get_str(&r, "INFERREDNAME"));
        if name.is_empty() {
            continue;
        }
        let table_id = get_str(&r, "TABLEID");
        let table_name = table_names.get(&table_id).cloned().unwrap_or_default();
        let raw_dtype = non_empty(
            &get_str(&r, "EXPLICITDATATYPE"),
            &get_str(&r, "INFERREDDATATYPE"),
        );

        out.push(ModelColumn {
            id: get_str(&r, "ID"),
            table_id,
            table_name,
            name,
            data_type: map_tabular_data_type(&raw_dtype),
            column_type: col_type,
            expression: get_str(&r, "EXPRESSION"),
            format_string: get_str(&r, "FORMATSTRING"),
            display_folder: get_str(&r, "DISPLAYFOLDER"),
            is_hidden: get_bool(&r, "ISHIDDEN"),
            is_key: get_bool(&r, "ISKEY"),
            is_available_in_mdx: get_bool_default(&r, "ISAVAILABLEINMDX", true),
            summarize_by: map_summarize_by(&get_str(&r, "SUMMARIZEBY")),
            description: get_str(&r, "DESCRIPTION"),
        });
    }
    out.sort_by(|a, b| {
        a.table_name
            .to_ascii_lowercase()
            .cmp(&b.table_name.to_ascii_lowercase())
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(out)
}

async fn query_measures(
    client: &mut XmlaHttpClient,
    table_names: &HashMap<String, String>,
) -> Result<Vec<ModelMeasure>, String> {
    let rows = query_dmv_maps(
        client,
        "SELECT [ID], [TableID], [Name], [Expression], [FormatString], [DisplayFolder], [IsHidden], [Description] FROM $SYSTEM.TMSCHEMA_MEASURES",
    )
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let name = get_str(&r, "NAME");
        if name.is_empty() {
            continue;
        }
        let table_id = get_str(&r, "TABLEID");
        let table_name = table_names.get(&table_id).cloned().unwrap_or_default();
        out.push(ModelMeasure {
            id: get_str(&r, "ID"),
            table_id,
            table_name,
            name,
            expression: get_str(&r, "EXPRESSION"),
            format_string: get_str(&r, "FORMATSTRING"),
            display_folder: get_str(&r, "DISPLAYFOLDER"),
            is_hidden: get_bool(&r, "ISHIDDEN"),
            description: get_str(&r, "DESCRIPTION"),
        });
    }
    out.sort_by(|a, b| {
        a.table_name
            .to_ascii_lowercase()
            .cmp(&b.table_name.to_ascii_lowercase())
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(out)
}

async fn query_relationships(
    client: &mut XmlaHttpClient,
    table_names: &HashMap<String, String>,
    col_lookup: &HashMap<String, (String, String)>,
) -> Result<Vec<ModelRelationship>, String> {
    let rows = query_dmv_maps(
        client,
        "SELECT [ID], [Name], [FromTableID], [FromColumnID], [ToTableID], [ToColumnID], [IsActive], [CrossFilteringBehavior], [FromCardinality], [ToCardinality] FROM $SYSTEM.TMSCHEMA_RELATIONSHIPS",
    )
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let from_table = table_names
            .get(&get_str(&r, "FROMTABLEID"))
            .cloned()
            .unwrap_or_default();
        let to_table = table_names
            .get(&get_str(&r, "TOTABLEID"))
            .cloned()
            .unwrap_or_default();
        let from_col = col_lookup
            .get(&get_str(&r, "FROMCOLUMNID"))
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        let to_col = col_lookup
            .get(&get_str(&r, "TOCOLUMNID"))
            .map(|(_, c)| c.clone())
            .unwrap_or_default();

        out.push(ModelRelationship {
            id: get_str(&r, "ID"),
            name: get_str(&r, "NAME"),
            from_table,
            from_column: from_col,
            to_table,
            to_column: to_col,
            is_active: get_bool_default(&r, "ISACTIVE", true),
            cross_filtering: map_cross_filtering(&get_str(&r, "CROSSFILTERINGBEHAVIOR")),
            from_cardinality: map_cardinality(&get_str(&r, "FROMCARDINALITY")),
            to_cardinality: map_cardinality(&get_str(&r, "TOCARDINALITY")),
        });
    }
    Ok(out)
}

async fn query_partitions(
    client: &mut XmlaHttpClient,
    table_names: &HashMap<String, String>,
) -> Result<Vec<ModelPartition>, String> {
    let rows = query_dmv_maps(
        client,
        "SELECT [ID], [TableID], [Name], [Mode], [State], [QueryDefinition] FROM $SYSTEM.TMSCHEMA_PARTITIONS",
    )
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let table_name = table_names
            .get(&get_str(&r, "TABLEID"))
            .cloned()
            .unwrap_or_default();
        out.push(ModelPartition {
            id: get_str(&r, "ID"),
            table_name,
            name: get_str(&r, "NAME"),
            mode: map_partition_mode(&get_str(&r, "MODE")),
            state: get_str(&r, "STATE"),
            query_definition: get_str(&r, "QUERYDEFINITION"),
        });
    }
    Ok(out)
}

async fn query_calculation_groups(
    client: &mut XmlaHttpClient,
    table_names: &HashMap<String, String>,
) -> Result<Vec<ModelCalculationGroup>, String> {
    let groups = query_dmv_maps(
        client,
        "SELECT [ID], [TableID], [Precedence] FROM $SYSTEM.TMSCHEMA_CALCULATION_GROUPS",
    )
    .await?;

    if groups.is_empty() {
        return Ok(Vec::new());
    }

    let items = query_dmv_maps(
        client,
        "SELECT [CalculationGroupID], [Name], [Ordinal], [Expression] FROM $SYSTEM.TMSCHEMA_CALCULATION_ITEMS",
    )
    .await
    .unwrap_or_default();

    let mut by_group: HashMap<String, Vec<ModelCalculationItem>> = HashMap::new();
    for item in items {
        let gid = get_str(&item, "CALCULATIONGROUPID");
        by_group.entry(gid).or_default().push(ModelCalculationItem {
            name: get_str(&item, "NAME"),
            ordinal: get_str(&item, "ORDINAL").parse().unwrap_or(0),
            expression: get_str(&item, "EXPRESSION"),
            format_string_expression: String::new(),
        });
    }

    let mut out = Vec::with_capacity(groups.len());
    for g in groups {
        let gid = get_str(&g, "ID");
        let table_name = table_names
            .get(&get_str(&g, "TABLEID"))
            .cloned()
            .unwrap_or_default();
        let mut g_items = by_group.remove(&gid).unwrap_or_default();
        g_items.sort_by_key(|i| i.ordinal);
        out.push(ModelCalculationGroup {
            table_name,
            precedence: get_str(&g, "PRECEDENCE").parse().unwrap_or(0),
            items: g_items,
        });
    }
    Ok(out)
}

fn sanitize_comment_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

fn escape_dax_table(s: &str) -> String {
    s.replace('\'', "''")
}

fn escape_dax_bracket(s: &str) -> String {
    s.replace(']', "]]")
}

fn escape_dax_string(s: &str) -> String {
    s.replace('"', "\"\"")
}

/// Extract referenced measure names `[MeasureName]` from a DAX expression while safely
/// ignoring comments (`--`, `//`, `/* ... */`), double-quoted string literals, and
/// table-qualified column references (`'Table'[Col]` or `Table[Col]`).
pub fn extract_measure_references(dax_expr: &str) -> Vec<String> {
    let bytes = dax_expr.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    while i < len {
        // Line comments: `--` or `//`
        if (bytes[i] == b'-' && i + 1 < len && bytes[i + 1] == b'-')
            || (bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/')
        {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment: `/* ... */`
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // String literal: `"..."` (escaped `""`)
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Quoted table name `'Table Name'` followed by `[ColOrMeasure]`
        if bytes[i] == b'\'' {
            i += 1;
            let mut tbl_name = String::new();
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        tbl_name.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let Some(ch) = dax_expr[i..].chars().next() else {
                    break;
                };
                tbl_name.push(ch);
                i += ch.len_utf8();
            }
            // If immediately followed by `[Ident]`, preserve the table qualifier so caller
            // can distinguish table-qualified columns from measures.
            let mut j = i;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && bytes[j] == b'[' {
                i = j + 1;
                let mut ident = String::new();
                while i < len {
                    if bytes[i] == b']' {
                        if i + 1 < len && bytes[i + 1] == b']' {
                            ident.push(']');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let Some(ch) = dax_expr[i..].chars().next() else {
                        break;
                    };
                    ident.push(ch);
                    i += ch.len_utf8();
                }
                let trimmed = ident.trim();
                let t_trimmed = tbl_name.trim();
                if !trimmed.is_empty() {
                    let qualified = format!("{}[{}]", t_trimmed, trimmed);
                    if seen.insert(qualified.to_ascii_lowercase()) {
                        out.push(qualified);
                    }
                }
            }
            continue;
        }
        // Unquoted table identifier `Sales[Column]` followed immediately by `[`
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start_id = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if i < len && bytes[i] == b'[' {
                let tbl_name = &dax_expr[start_id..i];
                i += 1;
                let mut ident = String::new();
                while i < len {
                    if bytes[i] == b']' {
                        if i + 1 < len && bytes[i + 1] == b']' {
                            ident.push(']');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    let Some(ch) = dax_expr[i..].chars().next() else {
                        break;
                    };
                    ident.push(ch);
                    i += ch.len_utf8();
                }
                let trimmed = ident.trim();
                if !trimmed.is_empty() {
                    let qualified = format!("{}[{}]", tbl_name, trimmed);
                    if seen.insert(qualified.to_ascii_lowercase()) {
                        out.push(qualified);
                    }
                }
            }
            continue;
        }
        // Bracketed identifier `[Name]` (with escaped `]]`)
        if bytes[i] == b'[' {
            i += 1;
            let mut ident = String::new();
            while i < len {
                if bytes[i] == b']' {
                    if i + 1 < len && bytes[i + 1] == b']' {
                        ident.push(']');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let Some(ch) = dax_expr[i..].chars().next() else {
            break;
        };
                ident.push(ch);
                i += ch.len_utf8();
            }
            let trimmed = ident.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
                out.push(trimmed.to_string());
            }
            continue;
        }
        i += dax_expr[i..].chars().next().map_or(1, char::len_utf8);
    }

    out
}

fn normalize_measure_lookup(raw: &str) -> (Option<String>, String) {
    let trimmed = raw.trim();
    // If single-quoted table prefix `'Sales [FY26]'[Revenue]`, scan past closing `'` (skipping `''`)
    // before looking for `[` so brackets inside the table name do not corrupt parsing.
    let open_b_opt = if trimmed.starts_with('\'') {
        let bytes = trimmed.as_bytes();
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
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'[' {
            Some(i)
        } else {
            None
        }
    } else {
        trimmed.find('[')
    };

    if let Some(open_b) = open_b_opt {
        if trimmed.ends_with(']') && open_b + 1 < trimmed.len() - 1 {
            let inner = trimmed[open_b + 1..trimmed.len() - 1]
                .replace("]]", "]")
                .trim()
                .to_string();
            let prefix = trimmed[..open_b].trim();
            if prefix.is_empty() {
                return (None, inner);
            }
            let tbl = prefix
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .map(|s| s.replace("''", "'"))
                .unwrap_or_else(|| prefix.to_string());
            return (Some(tbl), inner);
        }
    }
    if let Some((t, m)) = trimmed.split_once('.') {
        let t_clean = t.trim().trim_matches('\'').replace("''", "'");
        let m_clean = m
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .replace("]]", "]");
        if !t_clean.is_empty() && !m_clean.is_empty() {
            return (Some(t_clean), m_clean);
        }
    }
    (None, trimmed.to_string())
}

fn find_measure_in_schema<'a>(schema: &'a ModelSchema, target: &str) -> Option<&'a ModelMeasure> {
    let (tbl_opt, meas_name) = normalize_measure_lookup(target);
    if let Some(tbl) = tbl_opt {
        // Qualified reference `'T'[X]`: only match measure if table `T` actually owns measure `X`
        // (prevents false-positive dependency when `'Orders'[Margin]` is a column and `'Metrics'[Margin]` is a measure)
        if let Some(found) = schema.measures.iter().find(|m| {
            m.table_name.eq_ignore_ascii_case(&tbl) && m.name.eq_ignore_ascii_case(&meas_name)
        }) {
            return Some(found);
        }
        // If `target` had no `[` (so it came from a `.` inside an unbracketed measure name like
        // `Avg. Order Value`), fall back to exact measure name lookup.
        if !target.contains('[') {
            return schema
                .measures
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(target.trim()));
        }
        return None;
    }
    schema
        .measures
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(&meas_name))
}

/// Recursively resolve a measure and all of its transitive dependent measures into a single
/// runnable `DEFINE ... EVALUATE` DAX script (parity with DAX Studio's "Define Dependent Measures").
/// Cycle-safe via DFS visited set.
pub fn script_measure_with_dependencies(schema: &ModelSchema, measure_name: &str) -> String {
    let Some(root) = find_measure_in_schema(schema, measure_name) else {
        return script_model_object(schema, measure_name, "MEASURE");
    };

    let mut visited = std::collections::HashSet::new();
    let mut ordered: Vec<&ModelMeasure> = Vec::new();
    let mut stack: Vec<&ModelMeasure> = vec![root];
    visited.insert(root.name.to_ascii_lowercase());

    while let Some(curr) = stack.pop() {
        ordered.push(curr);
        for ref_name in extract_measure_references(&curr.expression) {
            if let Some(dep) = find_measure_in_schema(schema, &ref_name) {
                let key = dep.name.to_ascii_lowercase();
                if visited.insert(key) {
                    stack.push(dep);
                }
            }
        }
    }

    let dep_count = ordered.len().saturating_sub(1);
    let mut out = format!(
        "-- Measure + Dependent Measures ({} total, {} dependenc{})\n",
        ordered.len(),
        dep_count,
        if dep_count == 1 { "y" } else { "ies" }
    );
    if !root.description.trim().is_empty() {
        out.push_str(&format!(
            "-- Description: {}\n",
            sanitize_comment_line(&root.description)
        ));
    }

    let any_expr = ordered
        .iter()
        .any(|m| !m.expression.trim().is_empty() && !m.table_name.trim().is_empty());
    if any_expr {
        out.push_str("DEFINE\n");
        for (idx, m) in ordered.iter().enumerate() {
            let t_esc = escape_dax_table(&m.table_name);
            let m_esc = escape_dax_bracket(&m.name);
            let expr = m.expression.trim();
            if idx == 1 {
                out.push_str("\n    -- Referenced Dependencies\n");
            }
            if !m.format_string.is_empty() {
                out.push_str(&format!(
                    "    -- FormatString: {}\n",
                    sanitize_comment_line(&m.format_string)
                ));
            }
            if expr.is_empty() {
                out.push_str(&format!(
                    "    -- Note: '{}'[{}] expression unavailable (requires XMLA metadata access)\n",
                    sanitize_comment_line(&m.table_name),
                    sanitize_comment_line(&m.name)
                ));
            } else if m.table_name.trim().is_empty() {
                out.push_str(&format!(
                    "    -- Note: Measure [{}] has no owning table in schema metadata\n",
                    sanitize_comment_line(&m.name)
                ));
            } else {
                let indented = expr.replace('\n', "\n        ");
                out.push_str(&format!(
                    "    MEASURE '{}'[{}] =\n        {}\n",
                    t_esc, m_esc, indented
                ));
            }
        }
        out.push('\n');
    } else {
        out.push_str(
            "-- Note: Measure DAX expressions require XMLA metadata access; Power BI REST INFO.VIEW.MEASURES() omits expressions.\n",
        );
    }

    let s_esc = escape_dax_string(&root.name);
    let m_esc = escape_dax_bracket(&root.name);
    out.push_str(&format!("EVALUATE\n    ROW(\"{}\", [{}])\n", s_esc, m_esc));
    out
}

/// Generate a readable DAX / TMDL definition script for a table, measure (with or without
/// dependencies), calculated column, or calculation group (used by "View Definition" /
/// right-click scripting in Streamline Studio Desktop & VS Code/Cursor Object Explorer).
pub fn script_model_object(schema: &ModelSchema, name: &str, kind: &str) -> String {
    if kind.eq_ignore_ascii_case("MEASURE_DEPS") {
        return script_measure_with_dependencies(schema, name);
    }

    if kind.eq_ignore_ascii_case("CALC_COLUMN") || kind.eq_ignore_ascii_case("COLUMN") {
        let matched = schema.columns.iter().find(|c| {
            format!("{}.{}", c.table_name, c.name).eq_ignore_ascii_case(name)
                || format!("{}[{}]", c.table_name, c.name).eq_ignore_ascii_case(name)
                || format!("'{}'[{}]", c.table_name, c.name).eq_ignore_ascii_case(name)
                || c.name.eq_ignore_ascii_case(name)
        });
        if let Some(c) = matched {
            let t_esc = escape_dax_table(&c.table_name);
            let c_esc = escape_dax_bracket(&c.name);
            let mut out = format!(
                "-- Column: '{}'[{}] ({}, {})\n",
                sanitize_comment_line(&c.table_name),
                sanitize_comment_line(&c.name),
                sanitize_comment_line(&c.data_type),
                sanitize_comment_line(&c.column_type)
            );
            if !c.description.trim().is_empty() {
                out.push_str(&format!(
                    "-- Description: {}\n",
                    sanitize_comment_line(&c.description)
                ));
            }
            if !c.expression.trim().is_empty() {
                let indented = c.expression.trim().replace('\n', "\n        ");
                out.push_str(&format!(
                    "DEFINE\n    COLUMN '{}'[{}] =\n        {}\n\nEVALUATE\n    TOPN(100, VALUES('{}'[{}]))\n",
                    t_esc, c_esc, indented, t_esc, c_esc
                ));
            } else {
                out.push_str(&format!(
                    "EVALUATE\n    TOPN(100, VALUES('{}'[{}]))\n",
                    t_esc, c_esc
                ));
            }
            return out;
        }
    }

    if kind.eq_ignore_ascii_case("CALC_GROUP") {
        if let Some(cg) = schema
            .calculation_groups
            .iter()
            .find(|g| g.table_name.eq_ignore_ascii_case(name))
        {
            let mut out = format!(
                "-- Calculation Group: '{}' (Precedence: {})\n",
                sanitize_comment_line(&cg.table_name),
                cg.precedence
            );
            for item in &cg.items {
                out.push_str(&format!(
                    "-- Item [{}] (Ordinal {}): {}\n",
                    sanitize_comment_line(&item.name),
                    item.ordinal,
                    sanitize_comment_line(item.expression.trim())
                ));
            }
            out.push_str(&format!(
                "\nEVALUATE\n    '{}'\n",
                escape_dax_table(&cg.table_name)
            ));
            return out;
        }
    }

    if kind.eq_ignore_ascii_case("MEASURE") || kind.eq_ignore_ascii_case("FUNCTION") {
        if let Some(m) = find_measure_in_schema(schema, name) {
            let t_esc = escape_dax_table(&m.table_name);
            let m_esc = escape_dax_bracket(&m.name);
            let s_esc = escape_dax_string(&m.name);
            let mut out = format!(
                "-- Measure: '{}'[{}]\n",
                sanitize_comment_line(&m.table_name),
                sanitize_comment_line(&m.name)
            );
            if !m.description.trim().is_empty() {
                out.push_str(&format!("-- Description: {}\n", sanitize_comment_line(&m.description)));
            }
            if !m.format_string.is_empty() {
                out.push_str(&format!("-- FormatString: {}\n", sanitize_comment_line(&m.format_string)));
            }
            if !m.display_folder.is_empty() {
                out.push_str(&format!("-- DisplayFolder: {}\n", sanitize_comment_line(&m.display_folder)));
            }
            let expr = m.expression.trim();
            if expr.is_empty() || m.table_name.trim().is_empty() {
                out.push_str(if expr.is_empty() {
                    "-- Note: Measure DAX expression requires XMLA metadata access; Power BI REST INFO.VIEW.MEASURES() omits expressions.\n"
                } else {
                    "-- Note: Measure has no owning table in schema metadata; emitting EVALUATE only.\n"
                });
                out.push_str(&format!(
                    "EVALUATE\n    ROW(\"{}\", [{}])\n",
                    s_esc,
                    m_esc
                ));
            } else {
                out.push_str(&format!(
                    "DEFINE\n    MEASURE '{}'[{}] =\n        {}\n\nEVALUATE\n    ROW(\"{}\", [{}])\n",
                    t_esc,
                    m_esc,
                    expr,
                    s_esc,
                    m_esc
                ));
            }
            return out;
        }
    }

    // Table definition script (TMDL-style summary + starter EVALUATE TOPN)
    let mut out = format!("-- Semantic Model Table: '{}'\n", sanitize_comment_line(name));
    let cols: Vec<&ModelColumn> = schema
        .columns
        .iter()
        .filter(|c| c.table_name.eq_ignore_ascii_case(name))
        .collect();
    let meas: Vec<&ModelMeasure> = schema
        .measures
        .iter()
        .filter(|m| m.table_name.eq_ignore_ascii_case(name))
        .collect();

    out.push_str(&format!("-- Columns ({}):\n", cols.len()));
    for c in &cols {
        out.push_str(&format!(
            "--   [{}] : {} ({}){}\n",
            sanitize_comment_line(&c.name),
            sanitize_comment_line(&c.data_type),
            sanitize_comment_line(&c.column_type),
            if c.is_hidden { " [hidden]" } else { "" }
        ));
    }
    if !meas.is_empty() {
        out.push_str(&format!("-- Measures ({}):\n", meas.len()));
        for m in &meas {
            let first_line = m.expression.trim().lines().next().unwrap_or("");
            if first_line.is_empty() {
                out.push_str(&format!("--   [{}]\n", sanitize_comment_line(&m.name)));
            } else {
                out.push_str(&format!(
                    "--   [{}] = {}\n",
                    sanitize_comment_line(&m.name),
                    sanitize_comment_line(first_line)
                ));
            }
        }
    }
    // Include calculated-table / partition expression if present (DaxStudio#1504 parity)
    let table_parts: Vec<&ModelPartition> = schema
        .partitions
        .iter()
        .filter(|p| p.table_name.eq_ignore_ascii_case(name) && !p.query_definition.trim().is_empty())
        .collect();
    if !table_parts.is_empty() {
        out.push_str(&format!("-- Partitions / Table Definition ({}):\n", table_parts.len()));
        for p in &table_parts {
            out.push_str(&format!(
                "--   Partition '{}' [{}]:\n",
                sanitize_comment_line(&p.name),
                sanitize_comment_line(&p.mode)
            ));
            for line in p.query_definition.trim().lines().take(20) {
                out.push_str(&format!("--     {}\n", sanitize_comment_line(line)));
            }
        }
    }
    out.push_str(&format!("\nEVALUATE\nTOPN(100, '{}')\n", escape_dax_table(name)));
    out
}

/// Load Semantic Model schema via Power BI REST `executeQueries` using Microsoft's
/// `INFO.VIEW.TABLES()`, `INFO.VIEW.COLUMNS()`, `INFO.VIEW.MEASURES()`, and
/// `INFO.VIEW.RELATIONSHIPS()` DAX functions — works on ALL workspaces (Pro, PPU, Fabric)
/// even when XMLA endpoints are disabled or unreachable!
pub async fn load_model_schema_rest(
    token: &str,
    workspace_id: &str,
    dataset_id: &str,
    model_name: &str,
) -> Result<ModelSchema, String> {
    let tables_resp = crate::rest_fallback::execute_dax_rest(
        token,
        workspace_id,
        dataset_id,
        "EVALUATE INFO.VIEW.TABLES()",
        10_000,
    )
    .await?;
    let tables_rows = tables_resp
        .result_sets
        .first()
        .map(result_set_to_maps)
        .unwrap_or_default();

    let mut tables = Vec::with_capacity(tables_rows.len());
    for r in tables_rows {
        let name = get_view_str(&r, "NAME");
        if name.is_empty() {
            continue;
        }
        tables.push(ModelTable {
            id: get_view_str(&r, "ID"),
            name,
            description: get_view_str(&r, "DESCRIPTION"),
            is_hidden: get_view_bool(&r, "ISHIDDEN", false),
            data_category: get_view_str(&r, "DATACATEGORY"),
            is_private: get_view_bool(&r, "ISPRIVATE", false),
        });
    }
    tables.sort_by_key(|a| a.name.to_ascii_lowercase());

    let cols_rows = crate::rest_fallback::execute_dax_rest(
        token,
        workspace_id,
        dataset_id,
        "EVALUATE INFO.VIEW.COLUMNS()",
        50_000,
    )
    .await
    .ok()
    .and_then(|r| r.result_sets.into_iter().next())
    .map(|rs| result_set_to_maps(&rs))
    .unwrap_or_default();

    let mut columns = Vec::with_capacity(cols_rows.len());
    for r in cols_rows {
        let col_type = get_view_str(&r, "TYPE");
        if col_type.eq_ignore_ascii_case("RowNumber") {
            continue;
        }
        let name = get_view_str(&r, "NAME");
        if name.is_empty() {
            continue;
        }
        // Normalize human-readable INFO.VIEW.COLUMNS() DataType labels to match TMSCHEMA_*
        let norm_dtype = match get_view_str(&r, "DATATYPE").trim().to_ascii_lowercase().as_str() {
            "date/time" | "datetime" => "datetime".to_string(),
            "whole number" | "integer" | "int64" => "int64".to_string(),
            "decimal number" | "double" | "number" => "double".to_string(),
            "fixed decimal number" | "currency" | "decimal" => "decimal".to_string(),
            "true/false" | "boolean" | "bool" => "boolean".to_string(),
            "text" | "string" => "string".to_string(),
            other => other.to_string(),
        };
        let tname = get_view_str(&r, "TABLE");
        let tid = tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(&tname))
            .map(|t| t.id.clone())
            .unwrap_or_default();
        columns.push(ModelColumn {
            id: get_view_str(&r, "ID"),
            table_id: tid,
            table_name: tname,
            name,
            data_type: norm_dtype,
            column_type: if col_type.is_empty() {
                "Data".to_string()
            } else {
                col_type
            },
            expression: get_view_str(&r, "EXPRESSION"),
            format_string: get_view_str(&r, "FORMATSTRING"),
            display_folder: get_view_str(&r, "DISPLAYFOLDER"),
            is_hidden: get_view_bool(&r, "ISHIDDEN", false),
            is_key: get_view_bool(&r, "ISKEY", false),
            is_available_in_mdx: get_view_bool(&r, "ISAVAILABLEINMDX", true),
            summarize_by: map_summarize_by(&get_view_str(&r, "SUMMARIZEBY")),
            description: get_view_str(&r, "DESCRIPTION"),
        });
    }

    let meas_rows = crate::rest_fallback::execute_dax_rest(
        token,
        workspace_id,
        dataset_id,
        "EVALUATE INFO.VIEW.MEASURES()",
        25_000,
    )
    .await
    .ok()
    .and_then(|r| r.result_sets.into_iter().next())
    .map(|rs| result_set_to_maps(&rs))
    .unwrap_or_default();

    let mut measures = Vec::with_capacity(meas_rows.len());
    for r in meas_rows {
        let name = get_view_str(&r, "NAME");
        if name.is_empty() {
            continue;
        }
        measures.push(ModelMeasure {
            id: get_view_str(&r, "ID"),
            table_id: String::new(),
            table_name: get_view_str(&r, "TABLE"),
            name,
            expression: get_view_str(&r, "EXPRESSION"),
            format_string: get_view_str(&r, "FORMATSTRING"),
            display_folder: get_view_str(&r, "DISPLAYFOLDER"),
            is_hidden: get_view_bool(&r, "ISHIDDEN", false),
            description: get_view_str(&r, "DESCRIPTION"),
        });
    }

    let rel_rows = crate::rest_fallback::execute_dax_rest(
        token,
        workspace_id,
        dataset_id,
        "EVALUATE INFO.VIEW.RELATIONSHIPS()",
        10_000,
    )
    .await
    .ok()
    .and_then(|r| r.result_sets.into_iter().next())
    .map(|rs| result_set_to_maps(&rs))
    .unwrap_or_default();

    let mut relationships = Vec::with_capacity(rel_rows.len());
    for r in rel_rows {
        let cf_raw = get_view_str(&r, "CROSSFILTERINGBEHAVIOR");
        let cf_norm = match cf_raw.trim().to_ascii_lowercase().as_str() {
            "both" | "bothdirections" => "BothDirections".to_string(),
            "single" | "singledirection" | "onedirection" => "SingleDirection".to_string(),
            "automatic" => "Automatic".to_string(),
            _ => cf_raw,
        };
        relationships.push(ModelRelationship {
            id: get_view_str(&r, "ID"),
            name: get_view_str(&r, "NAME"),
            from_table: get_view_str(&r, "FROMTABLE"),
            from_column: get_view_str(&r, "FROMCOLUMN"),
            to_table: get_view_str(&r, "TOTABLE"),
            to_column: get_view_str(&r, "TOCOLUMN"),
            is_active: get_view_bool(&r, "ISACTIVE", true),
            cross_filtering: cf_norm,
            from_cardinality: get_view_str(&r, "FROMCARDINALITY"),
            to_cardinality: get_view_str(&r, "TOCARDINALITY"),
        });
    }

    Ok(ModelSchema {
        database_name: model_name.to_string(),
        tables,
        columns,
        measures,
        relationships,
        partitions: vec![],
        calculation_groups: vec![],
    })
}

fn get_view_str(row: &HashMap<String, String>, key: &str) -> String {
    let bracketed = format!("[{}]", key);
    row.get(&bracketed)
        .or_else(|| row.get(key))
        .cloned()
        .unwrap_or_default()
}

fn get_view_bool(row: &HashMap<String, String>, key: &str, default: bool) -> bool {
    let bracketed = format!("[{}]", key);
    match row
        .get(&bracketed)
        .or_else(|| row.get(key))
        .map(|s| s.trim().to_ascii_lowercase())
    {
        Some(v) if v == "true" || v == "1" => true,
        Some(v) if v == "false" || v == "0" => false,
        _ => default,
    }
}

pub(crate) fn get_str(row: &HashMap<String, String>, key: &str) -> String {
    row.get(key).cloned().unwrap_or_default()
}

pub(crate) fn get_bool(row: &HashMap<String, String>, key: &str) -> bool {
    get_bool_default(row, key, false)
}

pub(crate) fn get_bool_default(row: &HashMap<String, String>, key: &str, default: bool) -> bool {
    match row.get(key).map(|s| s.trim().to_ascii_lowercase()) {
        Some(v) if v == "true" || v == "1" => true,
        Some(v) if v == "false" || v == "0" => false,
        _ => default,
    }
}

fn non_empty(a: &str, b: &str) -> String {
    if !a.trim().is_empty() {
        a.trim().to_string()
    } else {
        b.trim().to_string()
    }
}

fn map_column_type(code: &str) -> String {
    match code.trim() {
        "1" => "Data".to_string(),
        "2" => "Calculated".to_string(),
        "3" => "RowNumber".to_string(),
        "4" => "CalculatedTableColumn".to_string(),
        other => other.to_string(),
    }
}

fn map_tabular_data_type(code: &str) -> String {
    match code.trim() {
        "2" => "string".to_string(),
        "6" => "int64".to_string(),
        "8" => "double".to_string(),
        "9" => "datetime".to_string(),
        "10" => "decimal".to_string(),
        "11" => "boolean".to_string(),
        "17" => "binary".to_string(),
        "19" => "variant".to_string(),
        other if !other.is_empty() => other.to_string(),
        _ => "variant".to_string(),
    }
}

fn map_cross_filtering(code: &str) -> String {
    match code.trim() {
        "1" => "SingleDirection".to_string(),
        "2" => "BothDirections".to_string(),
        "3" => "Automatic".to_string(),
        other => other.to_string(),
    }
}

fn map_cardinality(code: &str) -> String {
    match code.trim() {
        "1" => "One".to_string(),
        "2" => "Many".to_string(),
        other => other.to_string(),
    }
}

fn map_partition_mode(code: &str) -> String {
    match code.trim() {
        "0" => "Import".to_string(),
        "1" => "DirectQuery".to_string(),
        "2" => "Default".to_string(),
        "3" => "Push".to_string(),
        "4" => "Dual".to_string(),
        "5" => "DirectLake".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn map_summarize_by(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "default" => "Default".to_string(),
        "1" | "none" => "None".to_string(),
        "2" | "sum" => "Sum".to_string(),
        "3" | "min" => "Min".to_string(),
        "4" | "max" => "Max".to_string(),
        "5" | "count" => "Count".to_string(),
        "6" | "average" => "Average".to_string(),
        "7" | "distinctcount" => "DistinctCount".to_string(),
        other => other.to_string(),
    }
}

/// Extract all bracketed `[Name]` references from a DAX expression while preserving
/// an optional preceding `'Table'` or bare `Table` qualifier (`'Sales'[Amount]` -> `(Some("Sales"), "Amount")`).
/// Skips `--`, `//`, `/* ... */` comments and `"..."` string literals.
pub fn extract_dax_references_detailed(dax_expr: &str) -> Vec<(Option<String>, String)> {
    let bytes = dax_expr.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut out: Vec<(Option<String>, String)> = Vec::new();
    let mut seen: std::collections::HashSet<(Option<String>, String)> =
        std::collections::HashSet::new();

    while i < len {
        // Line comments: -- or //
        if i + 1 < len
            && ((bytes[i] == b'-' && bytes[i + 1] == b'-')
                || (bytes[i] == b'/' && bytes[i + 1] == b'/'))
        {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment: /* ... */
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // String literal: "..."
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Single-quoted table prefix: `'Table'[Col]`
        if bytes[i] == b'\'' {
            i += 1;
            let mut tbl = String::new();
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        tbl.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let Some(ch) = dax_expr[i..].chars().next() else {
                    break;
                };
                tbl.push(ch);
                i += ch.len_utf8();
            }
            let mut j = i;
            while j < len && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < len && bytes[j] == b'[' {
                let (ident, next_i) = read_bracketed_ident(dax_expr, j);
                i = next_i;
                let t_trim = tbl.trim().to_string();
                let c_trim = ident.trim().to_string();
                if !c_trim.is_empty() {
                    let key = (
                        Some(t_trim.to_ascii_lowercase()),
                        c_trim.to_ascii_lowercase(),
                    );
                    if seen.insert(key) {
                        out.push((Some(t_trim), c_trim));
                    }
                }
            }
            continue;
        }
        // Bare identifier (ASCII or Unicode) followed immediately by `[`: `Sales[Amount]` or `Café[Amount]`
        if let Some(ch) = dax_expr[i..].chars().next() {
            if ch.is_alphabetic() || ch == '_' {
                let start = i;
                while i < len {
                    let Some(c2) = dax_expr[i..].chars().next() else {
                        break;
                    };
                    if c2.is_alphanumeric() || c2 == '_' || c2 == '.' {
                        i += c2.len_utf8();
                    } else {
                        break;
                    }
                }
                let ident_before = dax_expr[start..i].trim();
                const DAX_KEYWORDS: &[&str] = &[
                    "RETURN", "NOT", "IN", "AND", "OR", "EVALUATE", "VAR", "DEFINE", "MEASURE",
                    "COLUMN", "TABLE", "ORDER", "BY", "ASC", "DESC", "START", "AT",
                ];
                let is_kw = DAX_KEYWORDS
                    .iter()
                    .any(|kw| ident_before.eq_ignore_ascii_case(kw));
                if !is_kw && i < len && bytes[i] == b'[' {
                    let (ident, next_i) = read_bracketed_ident(dax_expr, i);
                    i = next_i;
                    let c_trim = ident.trim().to_string();
                    if !c_trim.is_empty() {
                        let t_trim = ident_before.to_string();
                        let key = (
                            Some(t_trim.to_ascii_lowercase()),
                            c_trim.to_ascii_lowercase(),
                        );
                        if seen.insert(key) {
                            out.push((Some(t_trim), c_trim));
                        }
                    }
                }
                continue;
            }
        }
        // Unqualified `[MeasureOrColumn]`
        if bytes[i] == b'[' {
            let (ident, next_i) = read_bracketed_ident(dax_expr, i);
            i = next_i;
            let c_trim = ident.trim().to_string();
            if !c_trim.is_empty() {
                let key = (None, c_trim.to_ascii_lowercase());
                if seen.insert(key) {
                    out.push((None, c_trim));
                }
            }
            continue;
        }
        i += dax_expr[i..].chars().next().map_or(1, char::len_utf8);
    }

    out
}

fn read_bracketed_ident(s: &str, open_idx: usize) -> (String, usize) {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = open_idx + 1;
    let mut ident = String::new();
    while i < len {
        if bytes[i] == b']' {
            if i + 1 < len && bytes[i + 1] == b']' {
                ident.push(']');
                i += 2;
                continue;
            }
            i += 1;
            break;
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        ident.push(ch);
        i += ch.len_utf8();
    }
    (ident, i)
}

/// Build an interactive DAX Measure Dependency & Blast-Radius Graph across a Semantic Model.
///
/// When `focus_measure` is provided, computes both **upstream** transitive dependencies (measures
/// and columns used) and **downstream** transitive dependents (the blast radius — every measure
/// impacted if the focus measure changes). When `None`, returns the full model measure graph.
pub fn build_measure_lineage(
    schema: &ModelSchema,
    focus_measure: Option<&str>,
) -> crate::models::MeasureLineageGraph {
    use crate::models::{MeasureLineageEdge, MeasureLineageGraph, MeasureLineageNode};
    use std::collections::{HashMap, HashSet, VecDeque};

    // Index measures by lowercase name -> index in schema.measures
    let mut meas_by_lower: HashMap<String, usize> = HashMap::new();
    let mut meas_by_tbl_name: HashMap<(String, String), usize> = HashMap::new();
    for (idx, m) in schema.measures.iter().enumerate() {
        meas_by_lower
            .entry(m.name.to_ascii_lowercase())
            .or_insert(idx);
        meas_by_tbl_name.insert(
            (m.table_name.to_ascii_lowercase(), m.name.to_ascii_lowercase()),
            idx,
        );
    }

    // Index columns by (table_lower, col_lower) -> (table_name, col_name)
    let mut col_by_tbl_name: HashMap<(String, String), (String, String)> = HashMap::new();
    for c in &schema.columns {
        col_by_tbl_name.insert(
            (c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()),
            (c.table_name.clone(), c.name.clone()),
        );
    }

    // Build adjacency: measure_idx -> upstream measure indices & upstream column keys
    let n_meas = schema.measures.len();
    let mut upstream_meas: Vec<Vec<usize>> = vec![Vec::new(); n_meas];
    let mut downstream_meas: Vec<Vec<usize>> = vec![Vec::new(); n_meas];
    let mut upstream_cols: Vec<Vec<(String, String)>> = vec![Vec::new(); n_meas];
    let mut has_self_cycle = false;

    for (idx, m) in schema.measures.iter().enumerate() {
        let refs = extract_dax_references_detailed(&m.expression);
        let mut seen_m = HashSet::new();
        let mut seen_c = HashSet::new();

        for (tbl_opt, ident) in refs {
            let ident_low = ident.to_ascii_lowercase();
            if let Some(tbl) = tbl_opt {
                let tbl_low = tbl.to_ascii_lowercase();
                if let Some(&target_idx) = meas_by_tbl_name.get(&(tbl_low.clone(), ident_low.clone()))
                {
                    if target_idx == idx {
                        has_self_cycle = true;
                    } else if seen_m.insert(target_idx) {
                        upstream_meas[idx].push(target_idx);
                        downstream_meas[target_idx].push(idx);
                    }
                    continue;
                }
                if let Some((ct, cn)) = col_by_tbl_name.get(&(tbl_low.clone(), ident_low.clone())) {
                    if seen_c.insert((tbl_low, ident_low)) {
                        upstream_cols[idx].push((ct.clone(), cn.clone()));
                    }
                } else if seen_c.insert((tbl_low, ident_low)) {
                    upstream_cols[idx].push((tbl, ident));
                }
            } else if let Some(&target_idx) = meas_by_lower.get(&ident_low) {
                if target_idx == idx {
                    has_self_cycle = true;
                } else if seen_m.insert(target_idx) {
                    upstream_meas[idx].push(target_idx);
                    downstream_meas[target_idx].push(idx);
                }
            } else {
                // Possibly an unqualified column in the same table
                let same_tbl_key = (m.table_name.to_ascii_lowercase(), ident_low.clone());
                if let Some((ct, cn)) = col_by_tbl_name.get(&same_tbl_key) {
                    if seen_c.insert(same_tbl_key) {
                        upstream_cols[idx].push((ct.clone(), cn.clone()));
                    }
                }
            }
        }
    }

    // Cycle detection across measure graph (3-color DFS)
    let mut color = vec![0u8; n_meas]; // 0=unvisited, 1=visiting, 2=done
    let mut has_cycles = has_self_cycle;
    fn dfs_cycle(u: usize, adj: &[Vec<usize>], color: &mut [u8], has_cycles: &mut bool) {
        color[u] = 1;
        for &v in &adj[u] {
            if color[v] == 1 {
                *has_cycles = true;
            } else if color[v] == 0 {
                dfs_cycle(v, adj, color, has_cycles);
            }
        }
        color[u] = 2;
    }
    for i in 0..n_meas {
        if color[i] == 0 {
            dfs_cycle(i, &upstream_meas, &mut color, &mut has_cycles);
        }
    }

    let requested_focus = focus_measure.map(str::trim).filter(|s| !s.is_empty());
    let focus_idx = requested_focus.and_then(|target| {
        find_measure_in_schema(schema, target).and_then(|found| {
            schema.measures.iter().position(|m| {
                m.table_name.eq_ignore_ascii_case(&found.table_name)
                    && m.name.eq_ignore_ascii_case(&found.name)
            })
        })
    });

    // If caller explicitly requested a focus measure that does not exist, return empty focused graph
    // rather than silently dumping 250 unrelated model measures.
    if let Some(req) = requested_focus {
        if focus_idx.is_none() {
            return MeasureLineageGraph {
                model_name: schema.database_name.clone(),
                focus_measure: Some(req.to_string()),
                total_measures: n_meas,
                upstream_count: 0,
                downstream_count: 0,
                has_cycles,
                nodes: vec![],
                edges: vec![],
                mermaid: "flowchart LR\n".to_string(),
            };
        }
    }

    let mut nodes: Vec<MeasureLineageNode> = Vec::new();
    let mut edges: Vec<MeasureLineageEdge> = Vec::new();
    let mut edge_seen: HashSet<(String, String, String)> = HashSet::new();
    let mut col_nodes: HashMap<(String, String), String> = HashMap::new();

    let mut up_count = 0usize;
    let mut down_count = 0usize;

    let selected_measures: Vec<(usize, String, usize)> = if let Some(fidx) = focus_idx {
        // BFS upstream
        let mut up_depth: HashMap<usize, usize> = HashMap::new();
        let mut q = VecDeque::new();
        q.push_back((fidx, 0usize));
        while let Some((u, d)) = q.pop_front() {
            for &v in &upstream_meas[u] {
                if v != fidx && !up_depth.contains_key(&v) {
                    up_depth.insert(v, d + 1);
                    q.push_back((v, d + 1));
                }
            }
        }
        // BFS downstream (blast radius)
        let mut down_depth: HashMap<usize, usize> = HashMap::new();
        q.push_back((fidx, 0usize));
        while let Some((u, d)) = q.pop_front() {
            for &v in &downstream_meas[u] {
                if v != fidx && !down_depth.contains_key(&v) {
                    down_depth.insert(v, d + 1);
                    q.push_back((v, d + 1));
                }
            }
        }

        up_count = up_depth.len();
        down_count = down_depth.len();

        let mut list = vec![(fidx, "focus".to_string(), 0usize)];
        let mut all_ids: HashSet<usize> = HashSet::new();
        all_ids.insert(fidx);
        for (&idx, &d) in &up_depth {
            if all_ids.insert(idx) {
                let role = if down_depth.contains_key(&idx) {
                    "both".to_string()
                } else {
                    "upstream".to_string()
                };
                list.push((idx, role, d));
            }
        }
        for (&idx, &d) in &down_depth {
            if all_ids.insert(idx) {
                list.push((idx, "downstream".to_string(), d));
            }
        }
        list
    } else {
        // Full model graph (cap to 250 measures for UI responsiveness)
        (0..n_meas.min(250))
            .map(|i| (i, "model".to_string(), 0usize))
            .collect()
    };

    let selected_set: HashSet<usize> = selected_measures.iter().map(|(i, _, _)| *i).collect();

    for (idx, role, depth) in &selected_measures {
        let m = &schema.measures[*idx];
        let mid = format!("m_{}", idx);
        nodes.push(MeasureLineageNode {
            id: mid.clone(),
            label: m.name.clone(),
            table_name: m.table_name.clone(),
            node_type: "measure".to_string(),
            role: role.clone(),
            depth: *depth,
            expression: m.expression.clone(),
            format_string: m.format_string.clone(),
            description: m.description.clone(),
            upstream_count: upstream_meas[*idx].len() + upstream_cols[*idx].len(),
            downstream_count: downstream_meas[*idx].len(),
        });

        for &u in &upstream_meas[*idx] {
            if selected_set.contains(&u) {
                // Flow direction: dependency -> dependent (upstream -> downstream)
                let from_id = format!("m_{}", u);
                let to_id = mid.clone();
                if edge_seen.insert((from_id.clone(), to_id.clone(), "uses_measure".into())) {
                    edges.push(MeasureLineageEdge {
                        from_id,
                        to_id,
                        kind: "uses_measure".to_string(),
                    });
                }
            }
        }

        // Include direct upstream columns for focus/upstream nodes (or in small whole-model graphs)
        let include_cols = focus_idx.is_some() && (role == "focus" || role == "upstream" || role == "both")
            || (focus_idx.is_none() && n_meas <= 40);
        if include_cols {
            for (ct, cn) in &upstream_cols[*idx] {
                let ckey = (ct.to_ascii_lowercase(), cn.to_ascii_lowercase());
                let cid = if let Some(existing) = col_nodes.get(&ckey) {
                    if let Some(existing_node) = nodes.iter_mut().find(|n| n.id == *existing) {
                        existing_node.downstream_count += 1;
                    }
                    existing.clone()
                } else {
                    let new_id = format!("c_{}", col_nodes.len());
                    col_nodes.insert(ckey, new_id.clone());
                    nodes.push(MeasureLineageNode {
                        id: new_id.clone(),
                        label: format!("'{}'[{}]", ct, cn),
                        table_name: ct.clone(),
                        node_type: "column".to_string(),
                        role: "upstream".to_string(),
                        depth: depth + 1,
                        expression: String::new(),
                        format_string: String::new(),
                        description: String::new(),
                        upstream_count: 0,
                        downstream_count: 1,
                    });
                    new_id
                };
                if edge_seen.insert((cid.clone(), mid.clone(), "uses_column".into())) {
                    edges.push(MeasureLineageEdge {
                        from_id: cid,
                        to_id: mid.clone(),
                        kind: "uses_column".to_string(),
                    });
                }
            }
        }
    }

    // Generate Mermaid flowchart LR (valid Mermaid v10/v11 stadium syntax + strict label escaping)
    let mut mermaid = String::from("flowchart LR\n");
    for n in &nodes {
        let safe_lbl = n
            .label
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('#', "&#35;")
            .replace('`', "'")
            .replace(';', "&#59;")
            .replace(['\r', '\n'], " ");
        if n.node_type == "column" {
            mermaid.push_str(&format!("  {}[\"{}\"]\n", n.id, safe_lbl));
        } else {
            mermaid.push_str(&format!("  {}([\"[{}]\"])\n", n.id, safe_lbl));
        }
    }
    for e in &edges {
        if e.kind == "uses_column" {
            mermaid.push_str(&format!("  {} -.-> {}\n", e.from_id, e.to_id));
        } else {
            mermaid.push_str(&format!("  {} --> {}\n", e.from_id, e.to_id));
        }
    }
    if let Some(fidx) = focus_idx {
        mermaid.push_str(&format!(
            "  style m_{} fill:#2563eb,stroke:#93c5fd,color:#ffffff\n",
            fidx
        ));
    }

    MeasureLineageGraph {
        model_name: schema.database_name.clone(),
        focus_measure: focus_idx.map(|i| schema.measures[i].name.clone()),
        total_measures: n_meas,
        upstream_count: up_count,
        downstream_count: down_count,
        has_cycles,
        nodes,
        edges,
        mermaid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_measure_without_expression_emits_valid_evaluate() {
        let schema = ModelSchema {
            database_name: "Demo".to_string(),
            tables: vec![],
            columns: vec![],
            measures: vec![ModelMeasure {
                id: "1".to_string(),
                table_id: "1".to_string(),
                table_name: "#measures".to_string(),
                name: "Total_Income".to_string(),
                expression: String::new(),
                format_string: String::new(),
                display_folder: "P&L".to_string(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![],
            partitions: vec![],
            calculation_groups: vec![],
        };
        let dax = script_model_object(&schema, "Total_Income", "FUNCTION");
        assert!(!dax.contains("DEFINE"));
        assert!(dax.contains("EVALUATE\n    ROW(\"Total_Income\", [Total_Income])"));
    }

    #[test]
    fn script_measure_with_expression_emits_define_and_evaluate() {
        let schema = ModelSchema {
            database_name: "Demo".to_string(),
            tables: vec![],
            columns: vec![],
            measures: vec![ModelMeasure {
                id: "1".to_string(),
                table_id: "1".to_string(),
                table_name: "Sales".to_string(),
                name: "Revenue".to_string(),
                expression: "SUM('Sales'[Amount])".to_string(),
                format_string: "$#,0".to_string(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![],
            partitions: vec![],
            calculation_groups: vec![],
        };
        let dax = script_model_object(&schema, "Revenue", "MEASURE");
        assert!(dax.contains("DEFINE\n    MEASURE 'Sales'[Revenue] =\n        SUM('Sales'[Amount])"));
        assert!(dax.contains("EVALUATE\n    ROW(\"Revenue\", [Revenue])"));
    }

    #[test]
    fn resolves_transitive_measure_dependencies_and_handles_cycles() {
        let schema = ModelSchema {
            database_name: "Demo".to_string(),
            tables: vec![],
            columns: vec![ModelColumn {
                id: "c1".into(),
                table_id: "t1".into(),
                table_name: "Sales".into(),
                name: "ProfitCalc".into(),
                data_type: "double".into(),
                column_type: "Calculated".into(),
                expression: "'Sales'[Rev] - 'Sales'[Cost]".into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                is_key: false,
                is_available_in_mdx: true,
                summarize_by: String::new(),
                description: String::new(),
            }],
            measures: vec![
                ModelMeasure {
                    id: "1".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "Margin %".into(),
                    expression: "/* [IgnoredInComment] */ DIVIDE([Gross Margin], [Net Sales]) -- [AlsoIgnored]".into(),
                    format_string: "0.0%".into(),
                    display_folder: String::new(),
                    is_hidden: false,
                    description: String::new(),
                },
                ModelMeasure {
                    id: "2".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "Gross Margin".into(),
                    expression: "[Net Sales] - [Total Cost] + IF(\"[InString]\" = \"x\", 0, 0)".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: false,
                    description: String::new(),
                },
                ModelMeasure {
                    id: "3".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "Net Sales".into(),
                    expression: "SUM('Sales'[Amount])".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: false,
                    description: String::new(),
                },
                ModelMeasure {
                    id: "4".into(),
                    table_id: "t1".into(),
                    table_name: "Sales".into(),
                    name: "Total Cost".into(),
                    expression: "SUM('Sales'[Cost]) + 0 * [Margin %]".into(), // deliberate cycle
                    format_string: String::new(),
                    display_folder: String::new(),
                    is_hidden: false,
                    description: String::new(),
                },
            ],
            relationships: vec![],
            partitions: vec![],
            calculation_groups: vec![],
        };

        let refs = extract_measure_references(&schema.measures[0].expression);
        assert_eq!(refs, vec!["Gross Margin".to_string(), "Net Sales".to_string()]);
        let refs_gm = extract_measure_references(&schema.measures[1].expression);
        assert_eq!(refs_gm, vec!["Net Sales".to_string(), "Total Cost".to_string()]);

        let dax = script_model_object(&schema, "Margin %", "MEASURE_DEPS");
        assert!(dax.contains("4 total, 3 dependencies"));
        assert!(dax.contains("MEASURE 'Sales'[Margin %] ="));
        assert!(dax.contains("MEASURE 'Sales'[Gross Margin] ="));
        assert!(dax.contains("MEASURE 'Sales'[Net Sales] ="));
        assert!(dax.contains("MEASURE 'Sales'[Total Cost] ="));

        let col_dax = script_model_object(&schema, "Sales.ProfitCalc", "CALC_COLUMN");
        assert!(col_dax.contains("DEFINE\n    COLUMN 'Sales'[ProfitCalc] ="));

        // Regression test: dotted measure name (`Avg. Order Value`) & bracketed table (`'Sales [FY26]'[Revenue]`)
        let mut dotted_schema = schema.clone();
        dotted_schema.measures.push(ModelMeasure {
            id: "5".into(),
            table_id: "t2".into(),
            table_name: "Sales [FY26]".into(),
            name: "Avg. Order Value".into(),
            expression: "DIVIDE([Net Sales], COUNTROWS('Sales'))".into(),
            format_string: String::new(),
            display_folder: String::new(),
            is_hidden: false,
            description: String::new(),
        });
        let dotted_dax = script_model_object(&dotted_schema, "Avg. Order Value", "MEASURE");
        assert!(dotted_dax.contains("MEASURE 'Sales [FY26]'[Avg. Order Value] ="));
        let bracket_tbl_dax = script_model_object(&dotted_schema, "'Sales [FY26]'[Avg. Order Value]", "MEASURE");
        assert!(bracket_tbl_dax.contains("MEASURE 'Sales [FY26]'[Avg. Order Value] ="));

        let graph = build_measure_lineage(&schema, Some("Gross Margin"));
        assert_eq!(graph.focus_measure.as_deref(), Some("Gross Margin"));
        assert!(graph.has_cycles);
        assert!(graph.upstream_count >= 2);
        assert!(graph.downstream_count >= 1);
        assert!(graph.mermaid.contains("flowchart LR"));
        assert!(graph.nodes.iter().any(|n| n.label == "Gross Margin" && n.role == "focus"));

        // Regression test: multi-byte non-alphabetic UTF-8 chars (BOM, NBSP, em-dash, €) must never panic
        let utf8_refs = extract_dax_references_detailed(
            "\u{FEFF}VAR x =\u{00A0}[Net Sales] — [Total Cost] + €0\nRETURN Café[Revenue]",
        );
        assert!(utf8_refs.iter().any(|(t, c)| t.is_none() && c == "Net Sales"));
        assert!(utf8_refs.iter().any(|(t, c)| t.is_none() && c == "Total Cost"));
        assert!(utf8_refs.iter().any(|(t, c)| t.as_deref() == Some("Café") && c == "Revenue"));
    }
}
