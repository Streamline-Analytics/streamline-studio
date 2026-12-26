//! Extract static table arguments without interpreting or executing Python.
use std::collections::{BTreeMap, HashMap};

#[derive(Default)]
struct Call<'a> {
    name: &'a str,
    arguments: Vec<&'a str>,
    // A signature is useful for resolving a helper, but is never itself a call.
    definition_indent: Option<usize>,
    end: usize,
}

fn quote_end(bytes: &[u8], i: usize) -> Option<usize> {
    let q = bytes[i];
    let len = if bytes.get(i..i + 3) == Some(&[q, q, q]) {
        3
    } else {
        1
    };
    let mut p = i + len;
    while p < bytes.len() {
        if bytes[p] == b'\\' {
            p += 2;
        } else if bytes[p..].starts_with(&bytes[i..i + len]) {
            return Some(p + len);
        } else if len == 1 && bytes[p] == b'\n' {
            return None;
        } else {
            p += 1;
        }
    }
    None
}

// Split only at the current call's depth. In particular, strings passed to a
// nested .alias(), .mode(), .option() or a dict are not arguments of a writer.
fn calls(code: &str) -> Vec<Call<'_>> {
    let mut calls = Vec::new();
    let mut stack: Vec<(Call<'_>, usize)> = Vec::new();
    let bytes = code.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                i = quote_end(bytes, i)
                    .unwrap_or_else(|| i + code[i..].find('\n').unwrap_or(bytes.len() - i));
                continue;
            }
            b'#' => {
                let next = i + code[i..].find('\n').unwrap_or(bytes.len() - i);
                if let Some((_, start)) = stack.last_mut() {
                    if code[*start..i].trim().is_empty() {
                        *start = next;
                    }
                }
                i = next;
                continue;
            }
            b'(' | b'[' | b'{' => {
                let mut call = Call::default();
                if bytes[i] == b'(' {
                    let prefix = code[..i].trim_end();
                    let start = prefix
                        .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
                        .map_or(0, |p| p + prefix[p..].chars().next().unwrap().len_utf8());
                    call.name = &prefix[start..];
                    if prefix[..start].trim_end().ends_with("def") {
                        let before = prefix[..start].rsplit('\n').next().unwrap_or("");
                        if matches!(before.trim(), "def" | "async def") {
                            call.definition_indent = Some(before.len() - before.trim_start().len());
                        }
                    }
                }
                stack.push((call, i + 1));
            }
            b',' | b')' | b']' | b'}' => {
                if let Some((call, start)) = stack.last_mut() {
                    if !call.name.is_empty() {
                        let argument = code[*start..i].trim();
                        if !argument.is_empty() {
                            call.arguments.push(argument);
                        }
                    }
                    *start = i + 1;
                }
                if bytes[i] != b',' {
                    if let Some((mut call, _)) = stack.pop() {
                        if !call.name.is_empty() {
                            call.end = i + 1;
                            calls.push(call);
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    calls
}

// A helper may take source/target aliases, dataframes, formats and merge options.
// Prefer the most specific destination parameter and ignore ambiguous signatures.
fn helper_target<'a>(code: &str, call: &Call<'a>) -> Option<(usize, &'a str)> {
    let indent = call.definition_indent?;
    let mut candidate = None;
    let mut best = 0;
    for (i, arg) in call.arguments.iter().enumerate() {
        let name = arg.split([':', '=']).next()?.trim();
        let key = name.to_ascii_lowercase().replace('_', "");
        let score = match key.as_str() {
            "targettable"
            | "destinationtable"
            | "desttable"
            | "outputtable"
            | "sinktable"
            | "targettablename"
            | "destinationtablename"
            | "desttablename"
            | "outputtablename" => 4,
            "table" | "tablename" | "tbl" | "fulltablename" | "targettbl" => 3,
            "target" | "dest" | "destination" | "output" | "sink" => 2,
            _ if key.ends_with("table")
                && !key.starts_with("source")
                && !key.starts_with("input") =>
            {
                1
            }
            _ => continue,
        };
        if score > best {
            candidate = Some((i, name));
            best = score;
        } else if score == best {
            candidate = None;
        }
    }
    let target = candidate?;
    for (i, line) in code[call.end..].lines().enumerate() {
        let text = line.trim_start();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        if i > 0 && line.len() - text.len() <= indent {
            break;
        }
        let text = text.to_ascii_lowercase();
        if [
            "insert into",
            "insert overwrite",
            "merge into",
            "create table",
            "create or replace table",
            "saveastable",
            "totable(",
            "insertinto(",
            ".save(",
        ]
        .iter()
        .any(|s| text.contains(s))
        {
            return Some(target);
        }
    }
    None
}

fn literal<'a>(arg: &'a str, vars: &'a BTreeMap<String, String>) -> Option<&'a str> {
    if let Some(value) = vars.get(arg) {
        return Some(value);
    }
    let s = arg.trim_start_matches(['f', 'F', 'r', 'R', 'u', 'U']);
    if !s.starts_with(['\'', '"']) || quote_end(s.as_bytes(), 0)? != s.len() {
        return None;
    }
    let width = if s.starts_with("\"\"\"") || s.starts_with("'''") {
        3
    } else {
        1
    };
    let value = &s[width..s.len() - width];
    (!value.contains(['{', '}'])).then_some(value)
}

pub(super) fn table_arguments<'a>(
    code: &'a str,
    vars: &'a BTreeMap<String, String>,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let calls = calls(code);
    let helpers: HashMap<_, _> = calls
        .iter()
        .filter_map(|call| Some((call.name, helper_target(code, call)?)))
        .collect();
    let (mut reads, mut writes) = (Vec::new(), Vec::new());
    for call in calls.iter().filter(|c| c.definition_indent.is_none()) {
        let name = call.name.to_ascii_lowercase();
        let short = name.rsplit('.').next().unwrap_or_default();
        let (out, index, key) = match short {
            "saveastable" => (&mut writes, 0, "name"),
            "insertinto" | "totable" => (&mut writes, 0, "tableName"),
            "forname" if name.ends_with("deltatable.forname") => {
                (&mut writes, 1, "tableOrViewName")
            }
            "table" if name == "dlt.table" => (&mut writes, 0, "name"),
            "table"
                if matches!(
                    name.as_str(),
                    "spark.table" | "spark.read.table" | "spark.readstream.table" | ".table"
                ) =>
            {
                (&mut reads, 0, "tableName")
            }
            "read" | "read_stream" if name.starts_with("dlt.") => (&mut reads, 0, "name"),
            _ => match helpers.get(call.name) {
                Some(&(i, param)) => (&mut writes, i, param),
                None => continue,
            },
        };
        let arg = call
            .arguments
            .iter()
            .find_map(|s| {
                let (k, value) = s.split_once('=')?;
                k.trim().eq_ignore_ascii_case(key).then(|| value.trim())
            })
            .or_else(|| call.arguments.get(index).copied());
        if let Some(value) = arg.and_then(|s| literal(s, vars)) {
            out.push(value);
        }
    }
    (reads, writes)
}

#[cfg(test)]
mod tests {
    use super::super::parse_python_or_notebook_code;

    #[test]
    fn table_argument_only_even_with_helper_aliases_modes_and_nested_calls() {
        let code = r#"
def merge_delta(
    df, target_table: str, aliases=("source", "target"),
    mode="overwrite", target_alias="target"
):
    df.write.mode(mode).saveAsTable(target_table)

DEST = "Silver.dbo.Orders"
merge_delta(spark.table("Bronze.dbo.Orders").alias("source"),
            # a static table constant
            DEST, aliases=("input", "output"), mode="append")
merge_delta(mode="overwrite", target_table="Gold.dbo.Sales", df=df)
df.write.saveAsTable("Silver.dbo.Log", format="delta", mode="overwrite")
DeltaTable.forName(spark, "Silver.dbo.DeltaLog").alias("target")
@dlt.table(name="Silver.dbo.Audit", comment="metadata")
def log(): pass
# merge_delta(df, "not_a_table")
text = """df.write.saveAsTable("not_a_table")"""
"#;
        let parsed = parse_python_or_notebook_code(code, &[]);
        let mut writes: Vec<_> = parsed
            .table_writes
            .iter()
            .map(|(_, _, t)| t.as_str())
            .collect();
        writes.sort_unstable();
        assert_eq!(writes, ["Audit", "DeltaLog", "Log", "Orders", "Sales"]);
        assert_eq!(
            parsed.table_reads,
            [("Bronze".into(), "dbo".into(), "Orders".into())]
        );
    }

    #[test]
    fn bronze_constant_read_is_not_a_write_to_the_same_database() {
        let code = r#"
BRONZE_TABLE = "Bronze.sales.orders"
df = spark.sql(f"SELECT * FROM {BRONZE_TABLE}")
df.write.mode("overwrite").saveAsTable("Silver.sales.orders")
"#;
        let parsed = parse_python_or_notebook_code(code, &[]);
        assert_eq!(
            parsed.table_reads,
            [("Bronze".into(), "sales".into(), "orders".into())]
        );
        assert_eq!(
            parsed.table_writes,
            [("Silver".into(), "sales".into(), "orders".into())]
        );
    }

    #[test]
    fn preserve_real_tables_named_like_options_and_only_skip_qualified_self_reads() {
        let code = r#"
spark.table("Bronze.a.target")
spark.table("Silver.b.target")
spark.table("silver.a.TARGET")
df.write.saveAsTable("Silver.a.target")
df.write.saveAsTable("source")
df.write.saveAsTable("overwrite")
"#;
        let parsed = parse_python_or_notebook_code(code, &[]);
        assert_eq!(
            parsed.table_reads,
            [
                ("Bronze".into(), "a".into(), "target".into()),
                ("Silver".into(), "b".into(), "target".into()),
            ]
        );
        assert_eq!(parsed.table_writes.len(), 3);
    }
}
