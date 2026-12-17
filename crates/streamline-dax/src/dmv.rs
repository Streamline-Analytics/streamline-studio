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
    let rows = query_dmv_maps(
        client,
        "SELECT [ID], [TableID], [ExplicitName], [InferredName], [ExplicitDataType], [InferredDataType], [Type], [Expression], [FormatString], [DisplayFolder], [IsHidden], [IsKey], [IsAvailableInMDX], [Description] FROM $SYSTEM.TMSCHEMA_COLUMNS",
    )
    .await?;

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

/// Generate a readable DAX / TMDL definition script for a table or measure (used by "View Definition"
/// in Streamline Studio Desktop & VS Code/Cursor Object Explorer).
pub fn script_model_object(schema: &ModelSchema, name: &str, kind: &str) -> String {
    if kind.eq_ignore_ascii_case("MEASURE") || kind.eq_ignore_ascii_case("FUNCTION") {
        if let Some(m) = schema
            .measures
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name) || format!("{}[{}]", m.table_name, m.name).eq_ignore_ascii_case(name))
        {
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
            if expr.is_empty() {
                out.push_str(
                    "-- Note: Measure DAX expression requires XMLA ($SYSTEM.TMSCHEMA_MEASURES); Power BI REST INFO.VIEW.MEASURES() omits expressions.\n",
                );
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
}
