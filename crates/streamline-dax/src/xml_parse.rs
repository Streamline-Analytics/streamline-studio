//! Streaming pure-Rust XMLA SOAP 1.1 & Rowset / MDDataSet parser using `quick-xml`.
//! Handles:
//! - SOAP `<Fault>` / `<faultstring>` / XMLA `<Error Description="..."/>` diagnostics
//! - `<Session SessionId="..."/>` extraction from SOAP `<Header>`
//! - `<xsd:schema>` column definition + XMLA `_xHHHH_` column name decoding (`Table[Col]`)
//! - Streaming `<row>` extraction with `max_rows` cap so huge queries never OOM

use crate::models::{DaxColumn, DaxResultSet};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;

/// Decode XMLA's SQL/XML hex-encoded element names, e.g.
/// `Sales_x005B_Amount_x005D_` → `Sales[Amount]`
/// `_x005B_Total_x0020_Sales_x005D_` → `[Total Sales]`
pub fn decode_xmla_name(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if i + 6 < len
            && bytes[i] == b'_'
            && bytes[i + 1] == b'x'
            && bytes[i + 6] == b'_'
        {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 6]) {
                if let Ok(code) = u16::from_str_radix(hex, 16) {
                    if let Some(ch) = char::from_u32(code as u32) {
                        out.push(ch);
                        i += 7;
                        continue;
                    }
                }
            }
        }
        // Safe UTF-8 char step
        let ch = encoded[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strip XML namespace prefix (`soap:Fault` -> `Fault`, `xsd:element` -> `element`).
fn local_name(raw: &[u8]) -> &[u8] {
    match raw.iter().rposition(|&b| b == b':') {
        Some(pos) => &raw[pos + 1..],
        None => raw,
    }
}

/// Map XSD data types from XMLA `<xsd:element type="xsd:...">` to friendly labels.
fn friendly_xsd_type(xsd_type: &str) -> String {
    let lower = xsd_type
        .rsplit(':')
        .next()
        .unwrap_or(xsd_type)
        .to_ascii_lowercase();
    match lower.as_str() {
        "string" => "string".to_string(),
        "int" | "integer" | "long" | "short" | "unsignedint" | "unsignedlong" | "unsignedshort"
        | "byte" | "unsignedbyte" => "int64".to_string(),
        "double" | "float" => "double".to_string(),
        "decimal" => "decimal".to_string(),
        "boolean" => "bool".to_string(),
        "datetime" | "date" => "datetime".to_string(),
        "base64binary" => "binary".to_string(),
        "" => "variant".to_string(),
        other => other.to_string(),
    }
}

/// Parsed XMLA SOAP response (session ID + zero or more result sets + any fault/error).
#[derive(Debug, Clone)]
pub struct ParsedXmlaResponse {
    pub session_id: Option<String>,
    pub result_sets: Vec<DaxResultSet>,
    pub fault: Option<String>,
}

/// Parse an XMLA SOAP response body into session ID, typed rowsets, or fault error message.
pub fn parse_xmla_soap_response(xml: &str, max_rows: usize) -> Result<ParsedXmlaResponse, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut session_id: Option<String> = None;
    let mut fault_parts: Vec<String> = Vec::new();
    let mut in_fault = false;
    let mut in_fault_string = false;
    let mut in_detail_message = false;
    let mut fault_buf = String::new();
    let mut total_cells_materialized: usize = 0;
    const MAX_TOTAL_CELLS: usize = 2_000_000;

    // Schema & Rowset tracking (handles multiple <root> result sets cleanly)
    let mut result_sets: Vec<DaxResultSet> = Vec::new();
    let mut in_root = false;
    let mut in_schema = false;
    let mut row_complex_depth: usize = 0;

    let mut schema_cols: Vec<(String, DaxColumn)> = Vec::new(); // (raw_xml_name, DaxColumn)
    let mut col_index: HashMap<String, usize> = HashMap::new();
    let mut current_rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut total_rows_read: usize = 0;
    let mut truncated = false;

    let mut in_row = false;
    let mut row_depth: usize = 0;
    let mut active_col_raw: Option<String> = None;
    let mut active_col_buf = String::new();
    let mut current_row_map: HashMap<String, String> = HashMap::new();

    let mut buf = Vec::with_capacity(4096);

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name_bytes = e.name().as_ref().to_vec();
                let lname = local_name(&name_bytes);

                // Dispatch `in_row` FIRST so column names like `root`, `row`, `Error`, `faultstring` never break parsing!
                if in_row {
                    row_depth += 1;
                    if row_depth == 1 {
                        let is_nil = e.attributes().flatten().any(|a| {
                            local_name(a.key.as_ref()) == b"nil"
                                && a.unescape_value()
                                    .map(|v| v.eq_ignore_ascii_case("true"))
                                    .unwrap_or(false)
                        });
                        if !is_nil {
                            let raw_tag = String::from_utf8_lossy(lname).to_string();
                            active_col_raw = Some(raw_tag);
                            active_col_buf.clear();
                        }
                    }
                    buf.clear();
                    continue;
                }

                match lname {
                    b"Fault" => {
                        in_fault = true;
                    }
                    b"Session" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()).eq_ignore_ascii_case(b"SessionId") {
                                if let Ok(v) = attr.unescape_value() {
                                    let s = v.trim().to_string();
                                    if !s.is_empty() {
                                        session_id = Some(s);
                                    }
                                }
                            }
                        }
                    }
                    b"faultstring" if in_fault => {
                        in_fault_string = true;
                        fault_buf.clear();
                    }
                    b"Error" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()).eq_ignore_ascii_case(b"Description") {
                                if let Ok(v) = attr.unescape_value() {
                                    let s = v.trim().to_string();
                                    if !s.is_empty() && !fault_parts.contains(&s) {
                                        fault_parts.push(s);
                                    }
                                }
                            }
                        }
                    }
                    b"Message" if in_fault => {
                        in_detail_message = true;
                        fault_buf.clear();
                    }
                    b"root" => {
                        in_root = true;
                        schema_cols.clear();
                        col_index.clear();
                        current_rows.clear();
                        total_rows_read = 0;
                        truncated = false;
                    }
                    b"schema" if in_root => {
                        in_schema = true;
                    }
                    b"complexType" if in_schema => {
                        if row_complex_depth > 0 {
                            row_complex_depth += 1;
                        } else {
                            for attr in e.attributes().flatten() {
                                if local_name(attr.key.as_ref()) == b"name" {
                                    if let Ok(v) = attr.unescape_value() {
                                        if v.eq_ignore_ascii_case("row") {
                                            row_complex_depth = 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    b"element" if row_complex_depth == 1 => {
                        register_schema_element(&e, &mut schema_cols, &mut col_index);
                    }
                    b"row" if in_root && !in_schema => {
                        in_row = true;
                        row_depth = 0;
                        current_row_map.clear();
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let name_bytes = e.name().as_ref().to_vec();
                let lname = local_name(&name_bytes);
                if in_row {
                    if row_depth == 0 {
                        let is_nil = e.attributes().flatten().any(|a| {
                            local_name(a.key.as_ref()) == b"nil"
                                && a.unescape_value()
                                    .map(|v| v.eq_ignore_ascii_case("true"))
                                    .unwrap_or(false)
                        });
                        if !is_nil {
                            let raw_tag = String::from_utf8_lossy(lname).to_string();
                            current_row_map.insert(raw_tag, String::new());
                        }
                    }
                    buf.clear();
                    continue;
                }
                match lname {
                    b"Session" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()).eq_ignore_ascii_case(b"SessionId") {
                                if let Ok(v) = attr.unescape_value() {
                                    let s = v.trim().to_string();
                                    if !s.is_empty() {
                                        session_id = Some(s);
                                    }
                                }
                            }
                        }
                    }
                    b"Error" => {
                        for attr in e.attributes().flatten() {
                            if local_name(attr.key.as_ref()).eq_ignore_ascii_case(b"Description") {
                                if let Ok(v) = attr.unescape_value() {
                                    let s = v.trim().to_string();
                                    if !s.is_empty() && !fault_parts.contains(&s) {
                                        fault_parts.push(s);
                                    }
                                }
                            }
                        }
                    }
                    b"element" if row_complex_depth == 1 => {
                        register_schema_element(&e, &mut schema_cols, &mut col_index);
                    }
                    b"row" if in_root && !in_schema => {
                        total_rows_read += 1;
                        let next_cells = total_cells_materialized.saturating_add(schema_cols.len().max(1));
                        if current_rows.len() < max_rows && next_cells <= MAX_TOTAL_CELLS {
                            total_cells_materialized = next_cells;
                            current_rows.push(vec![None; schema_cols.len()]);
                        } else {
                            truncated = true;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(t)) => {
                let txt = t
                    .unescape()
                    .map(|c| c.into_owned())
                    .unwrap_or_else(|_| String::from_utf8_lossy(t.as_ref()).into_owned());
                if in_fault_string || in_detail_message {
                    if fault_buf.len() < 16_384 {
                        fault_buf.push_str(&txt);
                    }
                } else if active_col_raw.is_some() && row_depth == 1 {
                    let rem = (4 * 1024 * 1024usize).saturating_sub(active_col_buf.len());
                    if rem > 0 {
                        let slice = if txt.len() <= rem {
                            txt.as_str()
                        } else {
                            let mut end = rem;
                            while end > 0 && !txt.is_char_boundary(end) {
                                end -= 1;
                            }
                            &txt[..end]
                        };
                        active_col_buf.push_str(slice);
                    }
                }
            }
            Ok(Event::CData(c)) => {
                let txt = String::from_utf8_lossy(c.as_ref());
                if in_fault_string || in_detail_message {
                    if fault_buf.len() < 16_384 {
                        fault_buf.push_str(&txt);
                    }
                } else if active_col_raw.is_some() && row_depth == 1 {
                    let rem = (4 * 1024 * 1024usize).saturating_sub(active_col_buf.len());
                    if rem > 0 {
                        let slice = if txt.len() <= rem {
                            txt.as_ref()
                        } else {
                            let mut end = rem;
                            while end > 0 && !txt.is_char_boundary(end) {
                                end -= 1;
                            }
                            &txt[..end]
                        };
                        active_col_buf.push_str(slice);
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name_bytes = e.name().as_ref().to_vec();
                let lname = local_name(&name_bytes);

                if in_row {
                    if lname == b"row" && row_depth == 0 {
                        in_row = false;
                        total_rows_read += 1;

                        let next_cells = total_cells_materialized.saturating_add(schema_cols.len().max(current_row_map.len()).max(1));
                        if current_rows.len() < max_rows && next_cells <= MAX_TOTAL_CELLS {
                            for raw_k in current_row_map.keys() {
                                if !col_index.contains_key(raw_k) && schema_cols.len() < 4096 {
                                    let idx = schema_cols.len();
                                    let decoded = decode_xmla_name(raw_k);
                                    schema_cols.push((
                                        raw_k.clone(),
                                        DaxColumn {
                                            name: decoded,
                                            data_type: "string".to_string(),
                                        },
                                    ));
                                    col_index.insert(raw_k.clone(), idx);
                                    for prev in &mut current_rows {
                                        prev.push(None);
                                    }
                                }
                            }
                            total_cells_materialized = total_cells_materialized.saturating_add(schema_cols.len().max(1));
                            let mut row_vec = vec![None; schema_cols.len()];
                            for (raw_k, val) in current_row_map.drain() {
                                if let Some(&idx) = col_index.get(&raw_k) {
                                    row_vec[idx] = Some(val);
                                }
                            }
                            current_rows.push(row_vec);
                        } else {
                            truncated = true;
                            current_row_map.clear();
                        }
                    } else {
                        if row_depth == 1 {
                            if let Some(raw_col) = active_col_raw.take() {
                                current_row_map.insert(raw_col, std::mem::take(&mut active_col_buf));
                            }
                        }
                        row_depth = row_depth.saturating_sub(1);
                    }
                    buf.clear();
                    continue;
                }

                match lname {
                    b"Fault" => in_fault = false,
                    b"faultstring" if in_fault_string => {
                        in_fault_string = false;
                        let s = fault_buf.trim().to_string();
                        if !s.is_empty() && !fault_parts.contains(&s) {
                            fault_parts.push(s);
                        }
                        fault_buf.clear();
                    }
                    b"Message" if in_detail_message => {
                        in_detail_message = false;
                        let s = fault_buf.trim().to_string();
                        if !s.is_empty() && !fault_parts.contains(&s) {
                            fault_parts.push(s);
                        }
                        fault_buf.clear();
                    }
                    b"complexType" if row_complex_depth > 0 => {
                        row_complex_depth -= 1;
                    }
                    b"schema" if in_schema => {
                        in_schema = false;
                        row_complex_depth = 0;
                    }
                    b"root" if in_root => {
                        in_root = false;
                        if (!schema_cols.is_empty() || !current_rows.is_empty())
                            && result_sets.len() < 64
                        {
                            let columns = schema_cols.iter().map(|(_, c)| c.clone()).collect();
                            result_sets.push(DaxResultSet {
                                columns,
                                rows: std::mem::take(&mut current_rows),
                                truncated,
                                total_rows_read,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("XMLA XML parse error: {}", e)),
            _ => {}
        }
        buf.clear();
    }

    let fault = if fault_parts.is_empty() {
        None
    } else {
        Some(fault_parts.join(" — "))
    };

    Ok(ParsedXmlaResponse {
        session_id,
        result_sets,
        fault,
    })
}

fn register_schema_element(
    e: &quick_xml::events::BytesStart<'_>,
    schema_cols: &mut Vec<(String, DaxColumn)>,
    col_index: &mut HashMap<String, usize>,
) {
    let mut raw_name = String::new();
    let mut sql_field = String::new();
    let mut xsd_type = String::new();

    for attr in e.attributes().flatten() {
        let k = local_name(attr.key.as_ref());
        if let Ok(v) = attr.unescape_value() {
            match k {
                b"name" => raw_name = v.to_string(),
                b"field" => sql_field = v.to_string(),
                b"type" => xsd_type = v.to_string(),
                _ => {}
            }
        }
    }

    if !raw_name.is_empty() && !col_index.contains_key(&raw_name) && schema_cols.len() < 4096 {
        let display_name = if !sql_field.is_empty() {
            sql_field
        } else {
            decode_xmla_name(&raw_name)
        };
        let idx = schema_cols.len();
        schema_cols.push((
            raw_name.clone(),
            DaxColumn {
                name: display_name,
                data_type: friendly_xsd_type(&xsd_type),
            },
        ));
        col_index.insert(raw_name, idx);
    }
}

/// Convert a `DaxResultSet` into a vector of key-value maps (case-insensitive uppercase keys)
/// for ergonomic DMV row processing.
pub fn result_set_to_maps(rs: &DaxResultSet) -> Vec<HashMap<String, String>> {
    let col_names: Vec<String> = rs
        .columns
        .iter()
        .map(|c| c.name.to_ascii_uppercase())
        .collect();
    rs.rows
        .iter()
        .map(|row| {
            let mut map = HashMap::with_capacity(col_names.len());
            for (idx, val) in row.iter().enumerate() {
                if let (Some(k), Some(v)) = (col_names.get(idx), val) {
                    map.insert(k.clone(), v.clone());
                }
            }
            map
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_xmla_hex_column_names() {
        assert_eq!(decode_xmla_name("Sales_x005B_Amount_x005D_"), "Sales[Amount]");
        assert_eq!(
            decode_xmla_name("_x005B_Total_x0020_Revenue_x005D_"),
            "[Total Revenue]"
        );
        assert_eq!(decode_xmla_name("CATALOG_NAME"), "CATALOG_NAME");
    }

    #[test]
    fn parses_xmla_rowset_with_session_and_truncation() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
          <soap:Header>
            <Session xmlns="urn:schemas-microsoft-com:xml-analysis" SessionId="ABCD-1234" />
          </soap:Header>
          <soap:Body>
            <ExecuteResponse xmlns="urn:schemas-microsoft-com:xml-analysis">
              <return>
                <root xmlns="urn:schemas-microsoft-com:xml-analysis:rowset" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:sql="urn:schemas-microsoft-com:xml-sql">
                  <xsd:schema>
                    <xsd:complexType name="row">
                      <xsd:sequence>
                        <xsd:element sql:field="Sales[Region]" name="Sales_x005B_Region_x005D_" type="xsd:string" minOccurs="0"/>
                        <xsd:element sql:field="[Total Sales]" name="_x005B_Total_x0020_Sales_x005D_" type="xsd:double" minOccurs="0"/>
                      </xsd:sequence>
                    </xsd:complexType>
                  </xsd:schema>
                  <row>
                    <Sales_x005B_Region_x005D_>ANZ</Sales_x005B_Region_x005D_>
                    <_x005B_Total_x0020_Sales_x005D_>42000.5</_x005B_Total_x0020_Sales_x005D_>
                  </row>
                  <row>
                    <Sales_x005B_Region_x005D_>EMEA</Sales_x005B_Region_x005D_>
                  </row>
                  <row>
                    <Sales_x005B_Region_x005D_>AMER</Sales_x005B_Region_x005D_>
                    <_x005B_Total_x0020_Sales_x005D_>99000</_x005B_Total_x0020_Sales_x005D_>
                  </row>
                </root>
              </return>
            </ExecuteResponse>
          </soap:Body>
        </soap:Envelope>"#;

        let parsed = parse_xmla_soap_response(xml, 2).unwrap();
        assert_eq!(parsed.session_id.as_deref(), Some("ABCD-1234"));
        assert!(parsed.fault.is_none());
        assert_eq!(parsed.result_sets.len(), 1);
        let rs = &parsed.result_sets[0];
        assert_eq!(rs.columns[0].name, "Sales[Region]");
        assert_eq!(rs.columns[1].name, "[Total Sales]");
        assert_eq!(rs.columns[1].data_type, "double");
        assert_eq!(rs.rows.len(), 2);
        assert!(rs.truncated);
        assert_eq!(rs.total_rows_read, 3);
        assert_eq!(rs.rows[1][1], None);
    }

    #[test]
    fn extracts_soap_fault_and_xmla_error() {
        let xml = r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
          <soap:Body>
            <soap:Fault>
              <faultcode>XMLAnalysisError.0xc10a0007</faultcode>
              <faultstring>The syntax for 'SUMX' is incorrect.</faultstring>
              <detail>
                <Error ErrorCode="3238658055" Description="Query (1, 10) The syntax for 'SUMX' is incorrect." />
              </detail>
            </soap:Fault>
          </soap:Body>
        </soap:Envelope>"#;

        let parsed = parse_xmla_soap_response(xml, 100).unwrap();
        let fault = parsed.fault.expect("should parse SOAP fault");
        assert!(fault.contains("SUMX"));
    }
}
