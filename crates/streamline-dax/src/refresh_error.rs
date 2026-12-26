//! Power BI can encode a gateway exception inside a second JSON string in
//! errorDescription. Never forward the original payload to a UI, CLI or MCP.
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default)]
struct Failure {
    message: Option<String>,
    underlying: Option<String>,
    fields: BTreeMap<&'static str, String>,
    withheld: bool,
}

fn code(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })
}

impl Failure {
    fn read(&mut self, value: &Value, depth: u8, underlying: bool) {
        if depth > 10 {
            self.withheld = true;
            return;
        }
        match value {
            Value::String(s) => {
                let text = s.trim();
                if text.is_empty() {
                    return;
                }
                if text.len() > 64 * 1024 {
                    self.withheld = true;
                    return;
                }
                if text.starts_with(['[', '"']) {
                    if let Ok(v) = serde_json::from_str::<Value>(text) {
                        self.read(&v, depth + 1, underlying);
                        return;
                    }
                }
                // Some responses prefix the embedded object with "Data source error"
                // or append more provider text after it. Only inspect the object.
                if let Some(pos) = text.find('{') {
                    let mut json =
                        serde_json::Deserializer::from_str(&text[pos..]).into_iter::<Value>();
                    if let Some(Ok(v)) = json.next() {
                        self.read(&v, depth + 1, underlying);
                    } else {
                        self.withheld = true;
                    }
                    return;
                }
                // Driver messages can include connection strings or credentials even
                // when the structured DataSourcePath and ConnectionString are omitted.
                let lower = text.to_ascii_lowercase();
                if text.contains(['=', ';', '@', '\\', '<', '>'])
                    || text.chars().any(|c| c.is_control() && !c.is_whitespace())
                    || [
                        "://",
                        "[redactedviacredscan]",
                        "bearer ",
                        "authorization",
                        "password",
                        "passwd",
                        "pwd:",
                        "token:",
                        "secret:",
                        "api key:",
                        "connectionstring",
                        "dsn:",
                        "server:",
                        "eyj",
                    ]
                    .iter()
                    .any(|s| lower.contains(s))
                {
                    self.withheld = true;
                    return;
                }
                let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let clean = if line.chars().count() > 240 {
                    format!("{}…", line.chars().take(239).collect::<String>())
                } else {
                    line
                };
                let dest = if underlying {
                    &mut self.underlying
                } else {
                    &mut self.message
                };
                dest.get_or_insert(clean);
            }
            Value::Array(values) => {
                for v in values.iter().take(8) {
                    self.read(v, depth + 1, underlying);
                }
            }
            Value::Object(obj) => {
                for key in ["errorCode", "code"] {
                    if let Some(id) = code(&value[key]) {
                        self.fields.insert(key, id.to_string());
                    } else if value[key] == "[RedactedViaCredScan]" {
                        self.withheld = true;
                    }
                }
                for key in ["error", "pbi.error", "errorDescription", "message"] {
                    if let Some(nested) = obj.get(key) {
                        self.read(nested, depth + 1, underlying);
                    }
                }
                if let Some(details) = value["details"].as_array() {
                    for detail in details.iter().take(64) {
                        let v = &detail["detail"]["value"];
                        match detail["code"].as_str().unwrap_or_default() {
                            "DM_ErrorDetailNameCode_UnderlyingErrorMessage" => {
                                self.read(v, depth + 1, true)
                            }
                            "Microsoft.Data.Mashup.ValueError.Reason" => {
                                if let Some(reason) = code(v) {
                                    self.fields.insert("reason", reason.to_string());
                                }
                            }
                            "DM_ErrorDetailNameCode_UnderlyingHResult" => {
                                if let Some(n) =
                                    v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok())
                                {
                                    self.fields.insert("hResult", n.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn diagnostics(item: &Value) -> (String, String) {
    let status = item["status"].as_str().unwrap_or_default();
    let failed = status.eq_ignore_ascii_case("failed");
    if status.eq_ignore_ascii_case("completed") {
        return Default::default();
    }
    let mut failure = Failure::default();
    failure.read(&item["serviceExceptionJson"], 0, false);
    // Attempts are separate executions. Never attribute an earlier transient
    // error to a successful run, or combine diagnostics from different attempts.
    if failed && failure.underlying.is_none() {
        if let Some(attempt) = item["refreshAttempts"].as_array().and_then(|a| {
            a.iter()
                .filter(|v| !v["serviceExceptionJson"].is_null() && v["serviceExceptionJson"] != "")
                .max_by_key(|v| v["attemptId"].as_u64())
        }) {
            let mut last = Failure::default();
            last.read(&attempt["serviceExceptionJson"], 0, false);
            if last.underlying.is_some()
                || (failure.message.is_none()
                    && (last.message.is_some() || !last.fields.is_empty()))
            {
                if let Some(id) = attempt["attemptId"].as_u64() {
                    last.fields.insert("attemptId", id.to_string());
                }
                if let Some(kind @ ("Data" | "Query")) = attempt["type"].as_str() {
                    last.fields.insert("attemptType", kind.to_string());
                }
                failure = last;
            }
        }
    }
    failure.into_diagnostics(failed)
}

pub(super) fn http_error(value: &Value, status: u16) -> String {
    let mut failure = Failure::default();
    failure.read(value, 0, false);
    let (message, _) = failure.into_diagnostics(true);
    format!("Power BI refresh request failed (HTTP {status}). {message}")
}

impl Failure {
    fn into_diagnostics(mut self, failed: bool) -> (String, String) {
        let summary = self.underlying.or(self.message).unwrap_or_else(|| {
            if self.withheld {
                "Some error details were hidden to protect connection information.".to_string()
            } else if let Some(id) = self.fields.get("code").or(self.fields.get("errorCode")) {
                format!("Power BI reported {id}.")
            } else if failed {
                "Power BI did not provide a failure reason.".to_string()
            } else {
                String::new()
            }
        });
        if summary.is_empty() {
            return Default::default();
        }
        self.fields.insert("errorDescription", summary.clone());
        (summary, serde_json::json!(self.fields).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn gateway() -> Value {
        json!({ "error": {
            "code": "DM_GWPipeline_Gateway_MashupDataAccessError",
            "pbi.error": {"details":[
                {"code":"DM_ErrorDetailNameCode_UnderlyingErrorCode","detail":{"value":"-1"}},
                {"code":"ConnectionString","detail":{"value":"dsn=omit_me"}},
                {"code":"DM_ErrorDetailNameCode_UnderlyingErrorMessage","detail":{"value":"ERROR [HY000] Unexpected number of columns"}},
                {"code":"DM_ErrorDetailNameCode_UnderlyingHResult","detail":{"value":"-12"}},
                {"code":"Microsoft.Data.Mashup.ValueError.Reason","detail":{"value":"DataSource.Error"}}
            ]}
        }})
    }

    #[test]
    fn nested_gateway_error_shows_the_driver_message_and_only_diagnostic_fields() {
        let wrapped =
            json!({"errorCode":"ModelRefreshFailed","errorDescription":gateway().to_string()});
        for payload in [
            gateway(),
            wrapped.clone(),
            Value::String(wrapped.to_string()),
            json!({"error":{"message":format!("Data source error: {} (provider info)",gateway())}}),
        ] {
            let (message, details) =
                diagnostics(&json!({"status":"Failed","serviceExceptionJson":payload}));
            assert_eq!(message, "ERROR [HY000] Unexpected number of columns");
            assert!(!details.contains("omit_me"));
            let fields: Value = serde_json::from_str(&details).unwrap();
            assert_eq!(fields["reason"], "DataSource.Error");
            assert_eq!(fields["hResult"], "-12");
            assert_eq!(
                fields["code"],
                "DM_GWPipeline_Gateway_MashupDataAccessError"
            );
        }
    }

    #[test]
    fn latest_attempt_can_explain_a_failure_but_never_a_success() {
        let mut item = json!({"status":"Failed", "serviceExceptionJson":{"errorDescription":"Processing failed."},
            "refreshAttempts":[
                {"attemptId":2, "type":"Data","serviceExceptionJson":gateway().to_string()},
                {"attemptId":1, "type":"Query","serviceExceptionJson":{"errorDescription":"First attempt"}}
            ]
        });
        let (message, details) = diagnostics(&item);
        assert!(message.contains("HY000"));
        assert!(details.contains("Data") && details.contains("\"attemptId\":\"2\""));
        assert!(!details.contains("First attempt"));
        item["status"] = json!("Completed");
        assert_eq!(diagnostics(&item), Default::default());
    }

    #[test]
    fn malformed_json_and_connection_details_never_become_the_fallback() {
        for payload in [
            json!({"error":{"code":"[RedactedViaCredScan]","details":[{"value":"omit_me"}]}}),
            json!({"errorDescription":"ODBC: dsn=omit_me"}),
            json!({"errorDescription":"Bearer omit_me"}),
            json!({"error":{"message":"https://example.invalid/omit_me"}}),
            json!("{truncated: omit_me"),
            json!("omit_me".repeat(10000)),
        ] {
            let (message, details) =
                diagnostics(&json!({"status":"Failed","serviceExceptionJson":payload}));
            assert!(!message.is_empty());
            assert!(!format!("{message}{details}").contains("omit_me"));
            assert!(!http_error(&payload, 400).contains("omit_me"));
        }
    }

    #[test]
    fn short_errors_and_missing_reasons_stay_readable() {
        let failed = |v| diagnostics(&json!({"status":"Failed","serviceExceptionJson":v})).0;
        assert_eq!(
            failed(json!({"error":{"message":"Request\ntimed out."}})),
            "Request timed out."
        );
        assert_eq!(failed(json!("Source offline.")), "Source offline.");
        assert!(failed(json!({"errorCode":"ModelRefreshFailed"})).contains("ModelRefreshFailed"));
        assert!(failed(Value::Null).contains("did not provide"));
        assert_eq!(
            diagnostics(&json!({"status":"Unknown"})),
            Default::default()
        );
    }
}
