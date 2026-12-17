//! Pure-Rust `[MS-XMLA]` SOAP 1.1 over HTTPS client for Microsoft Fabric, Power BI Premium,
//! and Azure Analysis Services (`powerbi://...` and `asazure://...`).
//!
//! Features:
//! - Automatic Power BI Global Service cluster discovery (`powerbi://api.powerbi.com/v1.0/myorg/<ws>` -> cluster `/xmla` HTTPS URL)
//! - Stateful XMLA `SessionId` management (`BeginSession` / `Session` / `EndSession`)
//! - Automatic session recovery on idle/expired session errors (prevents DaxStudio#1500 / #268 hangs)
//! - Strict HTTPS host allowlist + XML escaping

use crate::models::DaxResultSet;
use crate::rest_fallback;
use crate::safety::{
    build_safe_microsoft_http_client, escape_xml, normalize_refresh_type, read_bounded_http_body,
    validate_guid, validate_microsoft_https_url, validate_model_object_name,
};
use crate::xml_parse::{parse_xmla_soap_response, ParsedXmlaResponse};
use serde_json::Value;

const XMLA_NS: &str = "urn:schemas-microsoft-com:xml-analysis";
const SOAP_ENV_NS: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const ENGINE_NS: &str = "http://schemas.microsoft.com/analysisservices/2003/engine";
const MAX_XMLA_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// Stateful XMLA-over-HTTPS client bound to a resolved cluster endpoint and optional catalog.
#[derive(Clone)]
pub struct XmlaHttpClient {
    http: reqwest::Client,
    /// Resolved HTTPS XMLA endpoint (e.g., `https://wabi-australia-southeast-b-primary-redirect.analysis.windows.net/xmla`)
    pub endpoint_url: String,
    /// Optional catalog (Semantic Model name)
    pub catalog: String,
    /// Entra ID Bearer token (redacted in Debug)
    token: String,
    /// Active XMLA SessionId (reused across commands; auto-renewed on expiry)
    pub session_id: Option<String>,
}

impl std::fmt::Debug for XmlaHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XmlaHttpClient")
            .field("endpoint_url", &self.endpoint_url)
            .field("catalog", &self.catalog)
            .field("token", &"[REDACTED]")
            .field("session_id", &self.session_id)
            .finish()
    }
}

impl XmlaHttpClient {
    /// Connect to a Power BI / Fabric XMLA endpoint (`powerbi://api.powerbi.com/v1.0/myorg/<Workspace>`,
    /// a workspace name/GUID, or an already-resolved `https://...analysis.windows.net/xmla` URL)
    /// or an Azure Analysis Services server (`asazure://<region>.asazure.windows.net/<server>`).
    pub async fn connect(
        endpoint_or_workspace: &str,
        catalog: &str,
        token: &str,
    ) -> Result<Self, String> {
        let http = build_safe_microsoft_http_client(120)?;

        let resolved_url = resolve_xmla_https_endpoint(&http, endpoint_or_workspace, token).await?;
        validate_microsoft_https_url(&resolved_url)?;

        Ok(Self {
            http,
            endpoint_url: resolved_url,
            catalog: catalog.trim().to_string(),
            token: token.to_string(),
            session_id: None,
        })
    }

    /// Explicitly begin a stateful XMLA session (`BeginSession` SOAP header).
    pub async fn begin_session(&mut self) -> Result<String, String> {
        let props = self.build_property_list(Some("Tabular"));
        let envelope = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  <soap:Header>
    <BeginSession xmlns="{XMLA_NS}" />
  </soap:Header>
  <soap:Body>
    <Execute xmlns="{XMLA_NS}">
      <Command><Statement /></Command>
      <Properties><PropertyList>{props}</PropertyList></Properties>
    </Execute>
  </soap:Body>
</soap:Envelope>"#
        );

        let parsed = self.post_soap("urn:schemas-microsoft-com:xml-analysis:Execute", &envelope, 10).await?;
        if let Some(sid) = parsed.session_id {
            self.session_id = Some(sid.clone());
            Ok(sid)
        } else if let Some(fault) = parsed.fault {
            Err(format!("XMLA BeginSession failed: {}", fault))
        } else {
            Err("XMLA server did not return a SessionId on BeginSession.".to_string())
        }
    }

    /// Gracefully close an active XMLA session (`EndSession`).
    pub async fn end_session(&mut self) {
        let Some(sid) = self.session_id.take() else {
            return;
        };
        let sid_esc = escape_xml(&sid);
        let envelope = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  <soap:Header>
    <EndSession xmlns="{XMLA_NS}" SessionId="{sid_esc}" />
  </soap:Header>
  <soap:Body>
    <Execute xmlns="{XMLA_NS}">
      <Command><Statement /></Command>
      <Properties><PropertyList /></Properties>
    </Execute>
  </soap:Body>
</soap:Envelope>"#
        );
        let _ = self
            .post_soap("urn:schemas-microsoft-com:xml-analysis:Execute", &envelope, 0)
            .await;
    }

    /// Run an XMLA `Discover` request (e.g., `DBSCHEMA_CATALOGS`, `DISCOVER_SESSIONS`,
    /// `DISCOVER_STORAGE_TABLES`, `MDSCHEMA_MEASURES`).
    pub async fn discover(
        &mut self,
        request_type: &str,
        restrictions_xml: &str,
        max_rows: usize,
    ) -> Result<Vec<DaxResultSet>, String> {
        let req_esc = escape_xml(request_type);
        let props = self.build_property_list(Some("Tabular"));

        for attempt in 0..2 {
            let header = self.session_header_xml();
            let envelope = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  {header}
  <soap:Body>
    <Discover xmlns="{XMLA_NS}">
      <RequestType>{req_esc}</RequestType>
      <Restrictions><RestrictionList>{restrictions_xml}</RestrictionList></Restrictions>
      <Properties><PropertyList>{props}</PropertyList></Properties>
    </Discover>
  </soap:Body>
</soap:Envelope>"#
            );

            let parsed = self
                .post_soap(
                    "urn:schemas-microsoft-com:xml-analysis:Discover",
                    &envelope,
                    max_rows,
                )
                .await?;

            if let Some(sid) = parsed.session_id {
                self.session_id = Some(sid);
            }

            if let Some(fault) = parsed.fault {
                if attempt == 0 && is_expired_session_fault(&fault) {
                    self.session_id = None;
                    continue;
                }
                return Err(format!("XMLA Discover({}) failed: {}", request_type, fault));
            }

            return Ok(parsed.result_sets);
        }

        Err(format!("XMLA Discover({}) failed after session retry.", request_type))
    }

    /// Execute a DAX query (`EVALUATE ...`) or DMV (`SELECT * FROM $SYSTEM....`) over XMLA-over-HTTPS.
    pub async fn execute_statement(
        &mut self,
        statement: &str,
        max_rows: usize,
    ) -> Result<Vec<DaxResultSet>, String> {
        let stmt_esc = escape_xml(statement);
        let props = self.build_property_list(Some("Tabular"));

        for attempt in 0..2 {
            let header = self.session_header_xml();
            let envelope = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  {header}
  <soap:Body>
    <Execute xmlns="{XMLA_NS}">
      <Command>
        <Statement>{stmt_esc}</Statement>
      </Command>
      <Properties>
        <PropertyList>{props}</PropertyList>
      </Properties>
    </Execute>
  </soap:Body>
</soap:Envelope>"#
            );

            let parsed = self
                .post_soap(
                    "urn:schemas-microsoft-com:xml-analysis:Execute",
                    &envelope,
                    max_rows,
                )
                .await?;

            if let Some(sid) = parsed.session_id {
                self.session_id = Some(sid);
            }

            if let Some(fault) = parsed.fault {
                if attempt == 0 && is_expired_session_fault(&fault) {
                    self.session_id = None;
                    continue;
                }
                return Err(fault);
            }

            return Ok(parsed.result_sets);
        }

        Err("XMLA Execute failed after session retry.".to_string())
    }

    /// Execute a raw XMLA `<Command>` body (e.g. `<ClearCache>`, `<Create>` Trace, `<Delete>` Trace,
    /// `<Subscribe>`, or TMSL `<Statement>{"refresh":...}</Statement>`).
    pub async fn execute_command_xml(
        &mut self,
        command_inner_xml: &str,
        max_rows: usize,
    ) -> Result<ParsedXmlaResponse, String> {
        let props = self.build_property_list(Some("Tabular"));

        for attempt in 0..2 {
            let header = self.session_header_xml();
            let envelope = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  {header}
  <soap:Body>
    <Execute xmlns="{XMLA_NS}">
      <Command>{command_inner_xml}</Command>
      <Properties><PropertyList>{props}</PropertyList></Properties>
    </Execute>
  </soap:Body>
</soap:Envelope>"#
            );

            let parsed = self
                .post_soap(
                    "urn:schemas-microsoft-com:xml-analysis:Execute",
                    &envelope,
                    max_rows,
                )
                .await?;

            if let Some(sid) = parsed.session_id.clone() {
                self.session_id = Some(sid);
            }

            if let Some(ref fault) = parsed.fault {
                if attempt == 0 && is_expired_session_fault(fault) {
                    self.session_id = None;
                    continue;
                }
                return Err(fault.clone());
            }

            return Ok(parsed);
        }

        Err("XMLA Command failed after session retry.".to_string())
    }

    /// Clear the VertiPaq / Formula Engine cache for the active Semantic Model (Catalog).
    /// Used before cold-cache benchmark runs.
    pub async fn clear_cache(&mut self, database_id_or_name: Option<&str>) -> Result<(), String> {
        let target = database_id_or_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.catalog.as_str());
        let db = validate_model_object_name(target, "Database")?;
        let db_esc = escape_xml(&db);

        let cmd = format!(
            r#"<ClearCache xmlns="{ENGINE_NS}"><Object><DatabaseID>{db_esc}</DatabaseID></Object></ClearCache>"#
        );
        self.execute_command_xml(&cmd, 0).await?;
        Ok(())
    }

    /// Execute a write-gated TMSL refresh on the model or specific tables.
    pub async fn refresh_tmsl(
        &mut self,
        database: &str,
        refresh_type: &str,
        tables: &[String],
    ) -> Result<String, String> {
        let db = validate_model_object_name(database, "Database")?;
        let rtype = normalize_refresh_type(refresh_type)?;

        let objects: Vec<Value> = if tables.is_empty() {
            vec![serde_json::json!({ "database": db })]
        } else {
            let mut out = Vec::with_capacity(tables.len());
            for t in tables {
                let tn = validate_model_object_name(t, "Table")?;
                out.push(serde_json::json!({ "database": db, "table": tn }));
            }
            out
        };

        let tmsl = serde_json::json!({
            "refresh": {
                "type": rtype,
                "objects": objects
            }
        })
        .to_string();

        self.execute_statement(&tmsl, 10).await?;
        Ok(format!(
            "TMSL refresh (type={}) completed on '{}'{}.",
            rtype,
            db,
            if tables.is_empty() {
                String::new()
            } else {
                format!(" [tables: {}]", tables.join(", "))
            }
        ))
    }

    /// List catalogs (Semantic Models) via `DBSCHEMA_CATALOGS`.
    pub async fn list_catalogs(&mut self) -> Result<Vec<String>, String> {
        let sets = self.discover("DBSCHEMA_CATALOGS", "", 1000).await?;
        let mut names = Vec::new();
        if let Some(rs) = sets.first() {
            let maps = crate::xml_parse::result_set_to_maps(rs);
            for m in maps {
                if let Some(name) = m.get("CATALOG_NAME") {
                    if !name.is_empty() {
                        names.push(name.clone());
                    }
                }
            }
        }
        Ok(names)
    }

    fn session_header_xml(&self) -> String {
        match &self.session_id {
            Some(sid) => {
                let esc = escape_xml(sid);
                format!(r#"<soap:Header><Session xmlns="{XMLA_NS}" SessionId="{esc}" /></soap:Header>"#)
            }
            None => format!(r#"<soap:Header><BeginSession xmlns="{XMLA_NS}" /></soap:Header>"#),
        }
    }

    fn build_property_list(&self, format_opt: Option<&str>) -> String {
        let mut props = String::new();
        if !self.catalog.is_empty() {
            props.push_str(&format!("<Catalog>{}</Catalog>", escape_xml(&self.catalog)));
        }
        if let Some(fmt) = format_opt {
            props.push_str(&format!("<Format>{}</Format>", escape_xml(fmt)));
        }
        props.push_str("<Content>SchemaData</Content>");
        props.push_str("<LocaleIdentifier>1033</LocaleIdentifier>");
        props
    }

    async fn post_soap(
        &self,
        soap_action: &str,
        envelope: &str,
        max_rows: usize,
    ) -> Result<ParsedXmlaResponse, String> {
        validate_microsoft_https_url(&self.endpoint_url)?;

        let resp = self
            .http
            .post(&self.endpoint_url)
            .bearer_auth(&self.token)
            .header("Content-Type", "text/xml; charset=utf-8")
            .header("SOAPAction", format!("\"{}\"", soap_action))
            .header("Accept", "text/xml")
            .body(envelope.to_string())
            .send()
            .await
            .map_err(|e| format!("XMLA HTTPS request failed: {}", e))?;

        let status = resp.status();
        let bytes = read_bounded_http_body(resp, MAX_XMLA_RESPONSE_BYTES).await?;
        let body = String::from_utf8_lossy(&bytes).into_owned();

        // SOAP Faults often come back with HTTP 500 — parse XML first so we surface the real DAX error!
        if body.trim_start().starts_with('<') {
            let parsed = parse_xmla_soap_response(&body, max_rows)?;
            if !status.is_success() && parsed.fault.is_none() {
                return Err(format!(
                    "XMLA HTTP {} from '{}': {}",
                    status.as_u16(),
                    self.endpoint_url,
                    truncate_snippet(&body, 400)
                ));
            }
            return Ok(parsed);
        }

        if !status.is_success() {
            return Err(format!(
                "XMLA HTTP {} from '{}': {}",
                status.as_u16(),
                self.endpoint_url,
                truncate_snippet(&body, 400)
            ));
        }

        Err(format!(
            "Unexpected non-XML response from XMLA endpoint: {}",
            truncate_snippet(&body, 200)
        ))
    }
}

/// Resolve `powerbi://api.powerbi.com/v1.0/myorg/<Workspace>`, `asazure://<region>.asazure.windows.net/<server>`,
/// or a direct `https://...` XMLA URL to the exact HTTPS POST endpoint for SOAP XMLA.
pub async fn resolve_xmla_https_endpoint(
    http: &reqwest::Client,
    endpoint_or_workspace: &str,
    token: &str,
) -> Result<String, String> {
    let trimmed = endpoint_or_workspace.trim();
    if trimmed.is_empty() {
        return Err("XMLA endpoint or workspace name is required.".to_string());
    }

    // 1. Already an HTTPS XMLA URL
    if trimmed.starts_with("https://") || trimmed.starts_with("HTTPS://") {
        validate_microsoft_https_url(trimmed)?;
        return Ok(trimmed.to_string());
    }

    // 2. Azure Analysis Services (`asazure://<region>.asazure.windows.net/<server>`)
    if let Some(rest) = trimmed
        .strip_prefix("asazure://")
        .or_else(|| trimmed.strip_prefix("ASAZURE://"))
    {
        let mut parts = rest.splitn(2, '/');
        let host = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let server = parts.next().unwrap_or("").trim().trim_end_matches('/');
        if host.is_empty()
            || server.is_empty()
            || !host.ends_with(".asazure.windows.net")
            || host.contains(['@', '?', '#', '/', '\\'])
        {
            return Err(
                "Invalid asazure:// URI. Expected asazure://<region>.asazure.windows.net/<server>"
                    .to_string(),
            );
        }
        let mut url = validate_microsoft_https_url(&format!("https://{}/webapi/xmla", host))?;
        url.query_pairs_mut().append_pair("server", server);
        let final_url = url.to_string();
        validate_microsoft_https_url(&final_url)?;
        return Ok(final_url);
    }

    // 3. Power BI / Fabric (`powerbi://api.powerbi.com/v1.0/myorg/<Workspace>` or plain Workspace Name/GUID)
    let ws_ref = rest_fallback::extract_workspace_segment(trimmed);
    let ws = rest_fallback::resolve_workspace(token, &ws_ref).await?;

    // Discover Power BI cluster URL for XMLA via Power BI Global Service
    let cluster_url = discover_powerbi_xmla_cluster(http, token, &ws.id, &ws.name).await?;
    validate_microsoft_https_url(&cluster_url)?;
    Ok(cluster_url)
}

/// Query Power BI's Global Service cluster discovery endpoint to obtain the regional
/// `https://wabi-*-redirect.analysis.windows.net/xmla` endpoint for a workspace.
async fn discover_powerbi_xmla_cluster(
    http: &reqwest::Client,
    token: &str,
    workspace_id: &str,
    workspace_name: &str,
) -> Result<String, String> {
    let wid = validate_guid(workspace_id, "Workspace")?;

    let candidates = [
        format!(
            "https://api.powerbi.com/powerbi/globalservice/v201606/clusterdetails?workspaceObjectId={}",
            wid
        ),
        "https://api.powerbi.com/powerbi/globalservice/v201606/clusterdetails".to_string(),
    ];

    for discover_url in &candidates {
        validate_microsoft_https_url(discover_url)?;
        let resp = match http.get(discover_url).bearer_auth(token).send().await {
            Ok(r) if r.status().is_success() => r,
            _ => continue,
        };
        let Ok(bytes) = read_bounded_http_body(resp, 1024 * 1024).await else {
            continue;
        };
        let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        // Power BI Global Service returns `clusterUrl` (and in some clouds `fixedClusterUri` / `clusterUri`)
        if let Some(cluster) = val
            .get("clusterUrl")
            .or_else(|| val.get("fixedClusterUri"))
            .or_else(|| val.get("clusterUri"))
            .and_then(|v| v.as_str())
        {
            let mut url = validate_microsoft_https_url(cluster)?;
            url.set_path("/xmla");
            {
                let mut qp = url.query_pairs_mut();
                qp.clear();
                qp.append_pair("workspaceId", &wid);
                qp.append_pair(
                    "vs",
                    &format!("powerbi://api.powerbi.com/v1.0/myorg/{}", workspace_name),
                );
            }
            let final_str = url.to_string();
            if validate_microsoft_https_url(&final_str).is_ok() {
                return Ok(final_str);
            }
        }
    }

    Err(format!(
        "Could not resolve Power BI XMLA cluster endpoint for workspace '{}' ({}). Ensure XMLA endpoint is enabled on the workspace capacity, or use REST mode.",
        workspace_name, wid
    ))
}

fn is_expired_session_fault(fault: &str) -> bool {
    let lower = fault.to_ascii_lowercase();
    lower.contains("session")
        && (lower.contains("expired")
            || lower.contains("not found")
            || lower.contains("invalid")
            || lower.contains("closed")
            || lower.contains("timeout"))
}

fn truncate_snippet(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        let mut end = max;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &s[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_expired_session_faults_for_auto_recovery() {
        assert!(is_expired_session_fault(
            "The session with ID 'abc' was not found or has expired."
        ));
        assert!(is_expired_session_fault("Session closed due to idle timeout."));
        assert!(!is_expired_session_fault("Syntax error in EVALUATE statement."));
    }
}
