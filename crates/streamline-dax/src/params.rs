//! Comment- and string-literal-aware `@ParamName` scanner & typed DAX parameter binder
//! for Power BI Paginated Reports / SSRS / parameterized DAX queries.

use crate::models::DaxParameterValue;
use crate::safety::validate_raw_dax_param_expr;
use chrono::NaiveDate;
use std::collections::{HashMap, HashSet};

/// Scan a DAX query and extract unique `@ParamName` parameter names in order of first appearance.
///
/// Strictly ignores `--`, `//`, and `/* ... */` comments, `"..."` strings, `'...'` table names,
/// `[...]` bracketed identifiers, and email-like tokens (`user@domain`) where `@` is preceded
/// by an alphanumeric or underscore character.
pub fn extract_dax_parameters(dax: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let spans = find_parameter_spans(dax);
    for (_, _, name) in spans {
        if seen.insert(name.to_ascii_lowercase()) {
            out.push(name);
        }
    }
    out
}

/// Bind typed parameter values into a DAX query, replacing `@ParamName` tokens outside comments
/// and literals with properly validated & escaped DAX literals.
pub fn bind_dax_parameters(dax: &str, params: &[DaxParameterValue]) -> Result<String, String> {
    if params.is_empty() {
        return Ok(dax.to_string());
    }
    let mut lookup: HashMap<String, String> = HashMap::new();
    for p in params {
        let name = p.name.trim().trim_start_matches('@');
        if name.is_empty() {
            return Err("Parameter name cannot be empty.".to_string());
        }
        let formatted = format_param_literal(&p.value, &p.data_type, name)?;
        lookup.insert(name.to_ascii_lowercase(), formatted);
    }

    let spans = find_parameter_spans(dax);
    if spans.is_empty() {
        return Ok(dax.to_string());
    }

    let mut result = String::with_capacity(dax.len() + 64);
    let mut cursor = 0usize;
    for (start, end, name) in spans {
        result.push_str(&dax[cursor..start]);
        if let Some(replacement) = lookup.get(&name.to_ascii_lowercase()) {
            result.push_str(replacement);
        } else {
            // Preserve unbound parameter token verbatim
            result.push_str(&dax[start..end]);
        }
        cursor = end;
    }
    result.push_str(&dax[cursor..]);
    Ok(result)
}

/// Parse a CLI `--param` argument in either `Name=Value` or `Name:type=Value` format.
/// Supported types: `string` (default), `integer` (`int`), `decimal` (`float`/`number`),
/// `boolean` (`bool`), `date`, `raw`.
pub fn parse_cli_param_arg(raw: &str) -> Result<DaxParameterValue, String> {
    let Some((lhs, val)) = raw.split_once('=') else {
        return Err(format!(
            "Invalid --param '{}': expected Name=Value or Name:type=Value.",
            raw
        ));
    };
    let lhs = lhs.trim().trim_start_matches('@');
    let (name, dtype) = if let Some((n, t)) = lhs.split_once(':') {
        (n.trim(), normalize_param_type(t.trim())?)
    } else {
        (lhs, "string".to_string())
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        || !name
            .chars()
            .next()
            .map(|c| c.is_ascii_alphabetic() || c == '_')
            .unwrap_or(false)
    {
        return Err(format!(
            "Invalid DAX parameter name '{}': must match [A-Za-z_][A-Za-z0-9_]*.",
            name
        ));
    }
    Ok(DaxParameterValue {
        name: name.to_string(),
        value: val.to_string(),
        data_type: dtype,
    })
}

fn normalize_param_type(t: &str) -> Result<String, String> {
    match t.to_ascii_lowercase().as_str() {
        "" | "str" | "string" | "text" => Ok("string".to_string()),
        "int" | "int64" | "integer" => Ok("integer".to_string()),
        "dec" | "decimal" | "float" | "double" | "number" => Ok("decimal".to_string()),
        "bool" | "boolean" => Ok("boolean".to_string()),
        "date" | "datetime" => Ok("date".to_string()),
        "raw" | "dax" | "table" => Ok("raw".to_string()),
        other => Err(format!(
            "Unsupported parameter type '{}'. Allowed: string, integer, decimal, boolean, date, raw.",
            other
        )),
    }
}

fn format_param_literal(value: &str, data_type: &str, name: &str) -> Result<String, String> {
    let dtype = normalize_param_type(data_type)?;
    match dtype.as_str() {
        "string" => {
            if value.chars().any(|c| c == '\0') {
                return Err(format!("Parameter '@{}' contains a NUL byte.", name));
            }
            let escaped = value.replace('"', "\"\"");
            Ok(format!("\"{}\"", escaped))
        }
        "integer" => {
            let trimmed = value.trim();
            let parsed: i64 = trimmed.parse().map_err(|_| {
                format!(
                    "Parameter '@{}' expects an integer value (got '{}').",
                    name, value
                )
            })?;
            Ok(parsed.to_string())
        }
        "decimal" => {
            let trimmed = value.trim();
            let parsed: f64 = trimmed.parse().map_err(|_| {
                format!(
                    "Parameter '@{}' expects a finite decimal value (got '{}').",
                    name, value
                )
            })?;
            if !parsed.is_finite() {
                return Err(format!(
                    "Parameter '@{}' must be a finite decimal number.",
                    name
                ));
            }
            Ok(trimmed.to_string())
        }
        "boolean" => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok("TRUE()".to_string()),
            "false" | "0" | "no" => Ok("FALSE()".to_string()),
            _ => Err(format!(
                "Parameter '@{}' expects a boolean (true/false), got '{}'.",
                name, value
            )),
        },
        "date" => {
            let trimmed = value.trim();
            let date_part = trimmed.split('T').next().unwrap_or(trimmed);
            let parsed = NaiveDate::parse_from_str(date_part, "%Y-%m-%d").map_err(|_| {
                format!(
                    "Parameter '@{}' expects a YYYY-MM-DD date (got '{}').",
                    name, value
                )
            })?;
            Ok(format!(
                "DATE({}, {}, {})",
                parsed.format("%Y"),
                parsed.format("%-m"),
                parsed.format("%-d")
            ))
        }
        "raw" => {
            validate_raw_dax_param_expr(value)?;
            Ok(value.trim().to_string())
        }
        _ => unreachable!(),
    }
}

/// Returns `(byte_start, byte_end, param_name_without_at)` for every `@ParamName` outside
/// comments, strings, single-quoted tables, and bracketed identifiers.
fn find_parameter_spans(dax: &str) -> Vec<(usize, usize, String)> {
    let bytes = dax.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut spans = Vec::new();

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
        // Double-quoted string literal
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
        // Single-quoted table literal
        if bytes[i] == b'\'' {
            i += 1;
            while i < len {
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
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
        // Bracketed identifier `[Name]` (note: DAX uses `[@Col]` for local query columns inside
        // SUMMARIZECOLUMNS / ADDCOLUMNS — skipping `[...]` ensures `[@Total]` is NEVER mistaken for a parameter!)
        if bytes[i] == b'[' {
            i += 1;
            while i < len {
                if bytes[i] == b']' {
                    if i + 1 < len && bytes[i + 1] == b']' {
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
        // `@ParamName` token
        if bytes[i] == b'@' {
            // Do not match email-like `foo@bar`
            let preceded_by_ident = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !preceded_by_ident
                && i + 1 < len
                && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
            {
                let start = i;
                i += 2;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                spans.push((start, i, dax[start + 1..i].to_string()));
                continue;
            }
        }
        i += 1;
    }

    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_params_ignoring_comments_strings_and_bracketed_at_columns() {
        let dax = r#"
            -- @IgnoredInLineComment
            /* @IgnoredInBlockComment */
            EVALUATE
            TOPN(
                @TopN,
                ADDCOLUMNS(
                    FILTER('Sales', 'Sales'[Region] = @Region && 'Sales'[Note] <> "@NotAParam" && 'Sales'[Date] >= @StartDate),
                    "[@LocalCol]", [Revenue]
                ),
                [@LocalCol], DESC
            )
        "#;
        let params = extract_dax_parameters(dax);
        assert_eq!(params, vec!["TopN", "Region", "StartDate"]);
    }

    #[test]
    fn binds_typed_parameters_safely_and_blocks_injection() {
        let dax = "EVALUATE TOPN(@TopN, FILTER('Sales', 'Sales'[Region] = @Region && 'Sales'[Date] >= @Start && 'Sales'[Active] = @Flag))";
        let bound = bind_dax_parameters(
            dax,
            &[
                DaxParameterValue { name: "TopN".into(), value: "25".into(), data_type: "integer".into() },
                DaxParameterValue { name: "Region".into(), value: "A\"PAC".into(), data_type: "string".into() },
                DaxParameterValue { name: "Start".into(), value: "2026-07-01".into(), data_type: "date".into() },
                DaxParameterValue { name: "Flag".into(), value: "true".into(), data_type: "boolean".into() },
            ],
        )
        .unwrap();
        assert!(bound.contains("TOPN(25,"));
        assert!(bound.contains("\"A\"\"PAC\""));
        assert!(bound.contains("DATE(2026, 7, 1)"));
        assert!(bound.contains("TRUE()"));

        // Injection via integer or raw parameter must fail
        assert!(bind_dax_parameters(
            dax,
            &[DaxParameterValue { name: "TopN".into(), value: "10; DROP TABLE Sales".into(), data_type: "integer".into() }]
        ).is_err());
        assert!(bind_dax_parameters(
            dax,
            &[DaxParameterValue { name: "TopN".into(), value: "10; DROP TABLE Sales".into(), data_type: "raw".into() }]
        ).is_err());
        // Comment-smuggling & unclosed-quote breakout attempts must be blocked
        assert!(bind_dax_parameters(
            dax,
            &[DaxParameterValue { name: "Region".into(), value: "\"APAC\") --".into(), data_type: "raw".into() }]
        ).is_err());
        assert!(bind_dax_parameters(
            dax,
            &[DaxParameterValue { name: "Region".into(), value: "\"; DROP TABLE Sales".into(), data_type: "raw".into() }]
        ).is_err());
        assert!(bind_dax_parameters(
            dax,
            &[DaxParameterValue { name: "Region".into(), value: "1 /*".into(), data_type: "raw".into() }]
        ).is_err());
        // Valid balanced raw DAX table literal succeeds
        assert!(bind_dax_parameters(
            dax,
            &[DaxParameterValue { name: "Region".into(), value: "{\"APAC\", \"EMEA\"}".into(), data_type: "raw".into() }]
        ).is_ok());
    }

    #[test]
    fn parses_cli_param_arguments() {
        let p = parse_cli_param_arg("TopN:integer=50").unwrap();
        assert_eq!(p.name, "TopN");
        assert_eq!(p.data_type, "integer");
        assert_eq!(p.value, "50");

        let p2 = parse_cli_param_arg("@Region=APAC").unwrap();
        assert_eq!(p2.name, "Region");
        assert_eq!(p2.data_type, "string");
        assert_eq!(p2.value, "APAC");
    }
}
