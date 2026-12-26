//! Pure-Rust `[MS-XMLA]` SOAP 1.1 over HTTPS client for Microsoft Fabric, Power BI Premium,
//! and Azure Analysis Services (`powerbi://...` and `asazure://...`).
//!
//! Features:
//! - Full 5-step Fabric / Power BI Premium XMLA HTTP handshake:
//!   1. `GET /powerbi/databases/v201606/workspaces?PreferClientRouting=true` (handles 307 home-cluster redirect)
//!   2. `POST /powerbi/databases/v201606/workspaces/<ws>/getDatabaseName?PreferClientRouting=true`
//!   3. `POST /metadata/v201606/generateastoken?PreferClientRouting=true` -> `MwcToken`
//!   4. `POST https://<region>.pbidedicated.windows.net/webapi/clusterResolve` -> `clusterFQDN` + `coreServerName`
//!   5. `POST https://<clusterFQDN>/webapi/xmla` with `Authorization: MwcToken <token>` + `x-ms-xmlaserver`
//! - Full Azure Analysis Services (`asazure://`) `clusterResolve` + `x-ms-xmlaserver` support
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

/// Resolved HTTPS XMLA connection parameters after cluster discovery and token exchange.
struct ResolvedXmlaConnection {
    endpoint_url: String,
    catalog: String,
    /// Internal Analysis Services `DatabaseID` (GUID on Power BI/Fabric, needed by `<ClearCache>`).
    database_id: Option<String>,
    auth_header: String,
    xmla_server: Option<String>,
}

/// Stateful XMLA-over-HTTPS client bound to a resolved cluster endpoint and optional catalog.
#[derive(Clone)]
pub struct XmlaHttpClient {
    http: reqwest::Client,
    /// Resolved HTTPS XMLA endpoint (e.g., `https://pbip...-australiasoutheast.pbidedicated.windows.net/webapi/xmla`)
    pub endpoint_url: String,
    /// Active XMLA catalog display name (used in `<Catalog>` for queries & DMVs)
    pub catalog: String,
    /// Internal Analysis Services `DatabaseID` (GUID on Power BI/Fabric, used in `<ClearCache>`)
    pub database_id: Option<String>,
    /// Full HTTP `Authorization` header value (`MwcToken <tok>` or `Bearer <tok>`, redacted in Debug)
    auth_header: String,
    /// Logical core Analysis Services server name sent via `x-ms-xmlaserver` header
    xmla_server: Option<String>,
    /// Active XMLA SessionId (reused across commands; auto-renewed on expiry)
    pub session_id: Option<String>,
}

impl std::fmt::Debug for XmlaHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XmlaHttpClient")
            .field("endpoint_url", &self.endpoint_url)
            .field("catalog", &self.catalog)
            .field("database_id", &self.database_id)
            .field("auth_header", &"[REDACTED]")
            .field("xmla_server", &self.xmla_server)
            .field("session_id", &self.session_id)
            .finish()
    }
}

impl XmlaHttpClient {
    /// Connect to a Power BI / Fabric XMLA endpoint (`powerbi://api.powerbi.com/v1.0/myorg/<Workspace>`,
    /// a workspace name/GUID, or an already-resolved `https://.../webapi/xmla` URL)
    /// or an Azure Analysis Services server (`asazure://<region>.asazure.windows.net/<server>`).
    pub async fn connect(
        endpoint_or_workspace: &str,
        catalog: &str,
        token: &str,
    ) -> Result<Self, String> {
        let http = build_safe_microsoft_http_client(120)?;

        let resolved =
            resolve_xmla_connection(&http, endpoint_or_workspace, catalog.trim(), token).await?;
        validate_microsoft_https_url(&resolved.endpoint_url)?;

        Ok(Self {
            http,
            endpoint_url: resolved.endpoint_url,
            catalog: resolved.catalog,
            database_id: resolved.database_id,
            auth_header: resolved.auth_header,
            xmla_server: resolved.xmla_server,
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
    <BeginSession soap:mustUnderstand="1" xmlns="{XMLA_NS}" />
  </soap:Header>
  <soap:Body>
    <Execute xmlns="{XMLA_NS}">
      <Command><Statement /></Command>
      <Properties><PropertyList>{props}</PropertyList></Properties>
    </Execute>
  </soap:Body>
</soap:Envelope>"#
        );

        let parsed = self
            .post_soap("urn:schemas-microsoft-com:xml-analysis:Execute", &envelope, 10)
            .await?;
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
    <EndSession soap:mustUnderstand="1" xmlns="{XMLA_NS}" SessionId="{sid_esc}" />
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

        Err(format!(
            "XMLA Discover({}) failed after session retry.",
            request_type
        ))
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
    /// Power BI / Fabric XMLA requires the internal `DatabaseID` GUID (from `getDatabaseName`)
    /// inside `<ClearCache><Object><DatabaseID>...</DatabaseID></Object></ClearCache>`.
    pub async fn clear_cache(&mut self, database_id_or_name: Option<&str>) -> Result<(), String> {
        let primary = database_id_or_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.database_id.as_deref())
            .unwrap_or(self.catalog.as_str());
        let db = validate_model_object_name(primary, "Database")?;
        let db_esc = escape_xml(&db);

        let cmd = format!(
            r#"<ClearCache xmlns="{ENGINE_NS}"><Object><DatabaseID>{db_esc}</DatabaseID></Object></ClearCache>"#
        );
        match self.execute_command_xml(&cmd, 0).await {
            Ok(_) => Ok(()),
            Err(first_err) => {
                // Fallback to catalog display name if DatabaseID GUID wasn't accepted (e.g. AAS/SSAS)
                if db != self.catalog && !self.catalog.is_empty() {
                    let cat = validate_model_object_name(&self.catalog, "Database")?;
                    let cat_esc = escape_xml(&cat);
                    let fallback_cmd = format!(
                        r#"<ClearCache xmlns="{ENGINE_NS}"><Object><DatabaseID>{cat_esc}</DatabaseID></Object></ClearCache>"#
                    );
                    if self.execute_command_xml(&fallback_cmd, 0).await.is_ok() {
                        return Ok(());
                    }
                }
                Err(first_err)
            }
        }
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

    /// Execute a write-gated TMSL `createOrReplace` JSON command over XMLA-over-HTTPS (v1.0.0 Authoring Lite).
    pub async fn execute_tmsl_json(&mut self, tmsl_json: &str) -> Result<(), String> {
        let trimmed = tmsl_json.trim();
        if !trimmed.starts_with('{') {
            return Err("TMSL payload must be a JSON object.".to_string());
        }
        self.execute_statement(trimmed, 10).await?;
        Ok(())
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
                format!(
                    r#"<soap:Header><Session soap:mustUnderstand="1" xmlns="{XMLA_NS}" SessionId="{esc}" /></soap:Header>"#
                )
            }
            None => format!(
                r#"<soap:Header><BeginSession soap:mustUnderstand="1" xmlns="{XMLA_NS}" /></soap:Header>"#
            ),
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

        let mut req = self
            .http
            .post(&self.endpoint_url)
            .header("Authorization", &self.auth_header)
            .header("Content-Type", "text/xml")
            .header("SOAPAction", format!("\"{}\"", soap_action))
            .header("Accept", "text/xml")
            .header("User-Agent", "StreamlineStudio-XMLA/1.0");

        if let Some(ref srv) = self.xmla_server {
            req = req
                .header("x-ms-xmlaserver", srv)
                .header("x-ms-xmlaclienttraits", "1")
                .header("x-ms-xmladedicatedconnection", "0")
                .header("x-ms-xmlacaps-negotiation-flags", "0,0,0,0,0")
                .header("x-ms-request-registration-id", uuid::Uuid::new_v4().to_string())
                .header("x-ms-accepts-continuations", "0")
                .header("x-ms-round-trip-id", "0")
                .header("x-ms-parent-activity-id", uuid::Uuid::new_v4().to_string());
        }

        let resp = req
            .body(envelope.to_string())
            .send()
            .await
            .map_err(|e| format!("XMLA HTTPS request failed: {}", e))?;

        let status = resp.status();
        let bytes = read_bounded_http_body(resp, MAX_XMLA_RESPONSE_BYTES).await?;
        let raw_body = String::from_utf8_lossy(&bytes);
        let body = raw_body.trim_start_matches('\u{feff}');

        // SOAP Faults often come back with HTTP 500 — parse XML first so we surface the real DAX error!
        if body.trim_start().starts_with('<') {
            let parsed = parse_xmla_soap_response(body, max_rows)?;
            if !status.is_success() && parsed.fault.is_none() {
                return Err(format!(
                    "XMLA HTTP {} from '{}': {}",
                    status.as_u16(),
                    self.endpoint_url,
                    truncate_snippet(body, 400)
                ));
            }
            return Ok(parsed);
        }

        if status.as_u16() == 401 {
            return Err(format!(
                "XMLA HTTP 401 from '{}': {} (Tip: Fabric XMLA requires Entra Browser SSO or Service Principal token; Azure CLI user tokens may be restricted on some capacities).",
                self.endpoint_url,
                truncate_snippet(body, 260)
            ));
        }

        if !status.is_success() {
            return Err(format!(
                "XMLA HTTP {} from '{}': {}",
                status.as_u16(),
                self.endpoint_url,
                truncate_snippet(body, 400)
            ));
        }

        Err(format!(
            "Unexpected non-XML response from XMLA endpoint: {}",
            truncate_snippet(body, 200)
        ))
    }
}

/// Build a non-redirecting HTTPS client so we can safely preserve `Authorization: Bearer` across
/// validated Microsoft 307 home-cluster redirects (reqwest strips `Authorization` on cross-host redirects).
fn build_no_redirect_http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("HTTP client init failed: {}", e))
}

/// Resolve `powerbi://api.powerbi.com/v1.0/myorg/<Workspace>`, `asazure://<region>.asazure.windows.net/<server>`,
/// or a direct `https://...` XMLA URL into the resolved HTTPS endpoint, catalog, `Authorization` header,
/// and `x-ms-xmlaserver` routing header.
async fn resolve_xmla_connection(
    http: &reqwest::Client,
    endpoint_or_workspace: &str,
    catalog: &str,
    token: &str,
) -> Result<ResolvedXmlaConnection, String> {
    let trimmed = endpoint_or_workspace.trim();
    if trimmed.is_empty() {
        return Err("XMLA endpoint or workspace name is required.".to_string());
    }

    // 1. Direct HTTPS XMLA URL
    if trimmed.starts_with("https://") || trimmed.starts_with("HTTPS://") {
        validate_microsoft_https_url(trimmed)?;
        return Ok(ResolvedXmlaConnection {
            endpoint_url: trimmed.to_string(),
            catalog: catalog.to_string(),
            database_id: None,
            auth_header: format!("Bearer {}", token),
            xmla_server: None,
        });
    }

    // 2. Azure Analysis Services (`asazure://<region>.asazure.windows.net/<server>`)
    if let Some(rest) = trimmed
        .strip_prefix("asazure://")
        .or_else(|| trimmed.strip_prefix("ASAZURE://"))
    {
        return resolve_aas_connection(http, rest, catalog, token).await;
    }

    // 3. Power BI / Fabric (`powerbi://api.powerbi.com/v1.0/myorg/<Workspace>` or plain Workspace Name/GUID)
    resolve_powerbi_xmla_connection(http, trimmed, catalog, token).await
}

async fn resolve_aas_connection(
    http: &reqwest::Client,
    rest: &str,
    catalog: &str,
    token: &str,
) -> Result<ResolvedXmlaConnection, String> {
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

    let resolve_url = format!("https://{}/webapi/clusterResolve", host);
    validate_microsoft_https_url(&resolve_url)?;

    let body = serde_json::json!({ "serverName": server });
    if let Ok(resp) = http.post(&resolve_url).json(&body).send().await {
        if resp.status().is_success() {
            if let Ok(bytes) = read_bounded_http_body(resp, 512 * 1024).await {
                if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                    if let Some(fqdn) = val.get("clusterFQDN").and_then(|v| v.as_str()) {
                        let core = val
                            .get("coreServerName")
                            .and_then(|v| v.as_str())
                            .unwrap_or(server)
                            .to_string();
                        let ep = format!("https://{}/webapi/xmla", fqdn.trim());
                        validate_microsoft_https_url(&ep)?;
                        return Ok(ResolvedXmlaConnection {
                            endpoint_url: ep,
                            catalog: catalog.to_string(),
                            database_id: None,
                            auth_header: format!("Bearer {}", token),
                            xmla_server: Some(core),
                        });
                    }
                }
            }
        }
    }

    // Fallback to direct regional host if clusterResolve wasn't needed
    let ep = format!("https://{}/webapi/xmla", host);
    validate_microsoft_https_url(&ep)?;
    Ok(ResolvedXmlaConnection {
        endpoint_url: ep,
        catalog: catalog.to_string(),
        database_id: None,
        auth_header: format!("Bearer {}", token),
        xmla_server: Some(server.to_string()),
    })
}

fn xmla_workspace<'a>(workspaces: &'a [Value], reference: &str) -> Result<&'a Value, String> {
    // A workspace ID from Fabric is authoritative, even if a different
    // workspace happens to use that string as its display name.
    let key = if uuid::Uuid::parse_str(reference).is_ok() { "id" } else { "name" };
    let mut matches = workspaces.iter().filter(|w| {
        w[key].as_str().is_some_and(|s| !s.is_empty() && s.eq_ignore_ascii_case(reference))
    });
    let workspace = matches.next().ok_or(
        "Could not resolve Power BI XMLA workspace. Check the signed-in tenant, workspace access and XMLA availability on this capacity.",
    )?;
    if matches.next().is_some() {
        return Err("Multiple XMLA workspaces match. Use the workspace ID to select the intended workspace.".into());
    }
    Ok(workspace)
}

/// Execute the 5-step Fabric / Power BI Premium XMLA discovery & token-exchange handshake.
async fn resolve_powerbi_xmla_connection(
    http: &reqwest::Client,
    endpoint_or_workspace: &str,
    catalog: &str,
    token: &str,
) -> Result<ResolvedXmlaConnection, String> {
    let ws_ref = rest_fallback::extract_workspace_segment(endpoint_or_workspace);
    let no_redir = build_no_redirect_http_client(60)?;

    // Step 1: GET /powerbi/databases/v201606/workspaces?PreferClientRouting=true
    // Manually follow 307/302 home-cluster redirect while validating the target host and preserving Bearer auth.
    let mut current_url =
        "https://api.powerbi.com/powerbi/databases/v201606/workspaces?PreferClientRouting=true"
            .to_string();
    let mut wabi_origin = String::new();
    let mut workspaces_bytes: Option<Vec<u8>> = None;

    for _hop in 0..4 {
        validate_microsoft_https_url(&current_url)?;
        let resp = no_redir
            .get(&current_url)
            .bearer_auth(token)
            .header("User-Agent", "StreamlineStudio-XMLA/1.0")
            .send()
            .await
            .map_err(|e| format!("Power BI XMLA workspace discovery failed: {}", e))?;

        let status = resp.status();
        if status.is_redirection() {
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "Power BI XMLA discovery redirect missing Location header.".to_string())?;
            let parsed = validate_microsoft_https_url(loc)?;
            wabi_origin = parsed.origin().ascii_serialization();
            current_url = parsed.to_string();
            continue;
        }

        if !status.is_success() {
            let err_bytes = read_bounded_http_body(resp, 64 * 1024).await.unwrap_or_default();
            return Err(format!(
                "Power BI XMLA workspace discovery failed (HTTP {}): {}",
                status.as_u16(),
                truncate_snippet(&String::from_utf8_lossy(&err_bytes), 240)
            ));
        }

        if wabi_origin.is_empty() {
            let parsed = validate_microsoft_https_url(&current_url)?;
            wabi_origin = parsed.origin().ascii_serialization();
        }
        workspaces_bytes = Some(read_bounded_http_body(resp, 8 * 1024 * 1024).await?);
        break;
    }

    let ws_bytes = workspaces_bytes
        .ok_or_else(|| "Too many redirects during Power BI XMLA workspace discovery.".to_string())?;
    let ws_val: Value = serde_json::from_slice(&ws_bytes)
        .map_err(|e| format!("Invalid JSON from Power BI XMLA workspace discovery: {}", e))?;
    let ws_arr = ws_val
        .as_array()
        .ok_or_else(|| "Power BI XMLA workspace discovery returned non-array JSON.".to_string())?;

    let ws_ref_trimmed = ws_ref.trim();
    let matched_ws = xmla_workspace(ws_arr, ws_ref_trimmed)?;

    let ws_id = matched_ws
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Workspace entry missing id.".to_string())?;
    let ws_id = validate_guid(ws_id, "Workspace")?;

    let cap_id = matched_ws
        .get("capacityObjectId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "Workspace '{}' is not assigned to a Fabric or Power BI Premium capacity (no XMLA endpoint).",
                ws_ref_trimmed
            )
        })?;
    let cap_id = validate_guid(cap_id, "Capacity")?;

    let cap_uri = matched_ws
        .get("capacityUri")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let region_pbid_host = extract_pbidedicated_host(cap_uri).ok_or_else(|| {
        format!(
            "Workspace '{}' capacityUri '{}' does not expose a pbidedicated XMLA host.",
            ws_ref_trimmed, cap_uri
        )
    })?;

    // Step 2: Resolve AS databaseName (GUID) + verify Public XMLA Endpoint is enabled
    let mut as_catalog = catalog.to_string();
    let mut as_database_id: Option<String> = None;
    let mut resolved_dataset_name: Option<String> = if catalog.is_empty() {
        None
    } else {
        Some(catalog.to_string())
    };

    if !catalog.is_empty() {
        let get_db_url = format!(
            "{}/powerbi/databases/v201606/workspaces/{}/getDatabaseName?PreferClientRouting=true",
            wabi_origin, ws_id
        );
        validate_microsoft_https_url(&get_db_url)?;
        let db_req = serde_json::json!({
            "datasetName": catalog,
            "workspaceType": 2
        });
        let resp = http
            .post(&get_db_url)
            .bearer_auth(token)
            .header("User-Agent", "StreamlineStudio-XMLA/1.0")
            .json(&db_req)
            .send()
            .await
            .map_err(|e| format!("Power BI getDatabaseName failed: {}", e))?;

        if resp.status().is_success() {
            if let Ok(bytes) = read_bounded_http_body(resp, 512 * 1024).await {
                if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                    let entry = val.as_array().and_then(|a| a.first()).unwrap_or(&val);
                    if entry
                        .get("isAccessAllowedByPublicXmlaEndpoint")
                        .and_then(|v| v.as_bool())
                        == Some(false)
                    {
                        return Err(
                            "Public XMLA endpoint is disabled on this capacity. Enable XMLA Endpoint (Read Only or Read Write) in Fabric / Power BI Capacity Settings."
                                .to_string(),
                        );
                    }
                    // Power BI / Fabric XMLA expects the friendly dataset display name in `<Catalog>`
                    // (for queries/DMVs), while `<ClearCache><Object><DatabaseID>` expects the
                    // internal `databaseName` GUID returned by `getDatabaseName`.
                    if let Some(db_guid) = entry
                        .get("databaseName")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        as_database_id = Some(db_guid.to_string());
                    }
                    if let Some(ds_name) = entry
                        .get("datasetName")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        as_catalog = ds_name.to_string();
                        resolved_dataset_name = Some(ds_name.to_string());
                    }
                }
            }
        }
    }

    // Step 3: Exchange Power BI Bearer token for an Analysis Services workload `MwcToken`
    let gen_tok_url = format!(
        "{}/metadata/v201606/generateastoken?PreferClientRouting=true",
        wabi_origin
    );
    validate_microsoft_https_url(&gen_tok_url)?;
    let tok_body = serde_json::json!({
        "applyAuxiliaryPermission": false,
        "auxiliaryPermissionOwner": Value::Null,
        "bypassBuildPermission": false,
        "capacityObjectId": cap_id,
        "datasetName": resolved_dataset_name,
        "intendedUsage": 0,
        "sourceCapacityObjectId": Value::Null,
        "workspaceObjectId": ws_id
    });
    let tok_resp = http
        .post(&gen_tok_url)
        .bearer_auth(token)
        .header("User-Agent", "StreamlineStudio-XMLA/1.0")
        .json(&tok_body)
        .send()
        .await
        .map_err(|e| format!("Power BI generateastoken failed: {}", e))?;

    let tok_status = tok_resp.status();
    let tok_bytes = read_bounded_http_body(tok_resp, 512 * 1024).await?;
    if !tok_status.is_success() {
        return Err(format!(
            "Power BI generateastoken failed (HTTP {}): {}",
            tok_status.as_u16(),
            truncate_snippet(&String::from_utf8_lossy(&tok_bytes), 240)
        ));
    }
    let tok_json: Value = serde_json::from_slice(&tok_bytes)
        .map_err(|e| format!("Invalid JSON from generateastoken: {}", e))?;
    let mwc_token = tok_json
        .get("Token")
        .or_else(|| tok_json.get("token"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Power BI generateastoken response missing Token.".to_string())?
        .to_string();

    // Step 4: Resolve capacity clusterFQDN + coreServerName via regional pbidedicated gateway
    let cluster_resolve_url = format!("https://{}/webapi/clusterResolve", region_pbid_host);
    validate_microsoft_https_url(&cluster_resolve_url)?;
    let cr_body = serde_json::json!({
        "databaseName": Value::Null,
        "premiumPublicXmlaEndpoint": true,
        "serverName": cap_id
    });
    let cr_resp = http
        .post(&cluster_resolve_url)
        .header("User-Agent", "StreamlineStudio-XMLA/1.0")
        .json(&cr_body)
        .send()
        .await
        .map_err(|e| format!("pbidedicated clusterResolve failed: {}", e))?;

    let cr_status = cr_resp.status();
    let cr_bytes = read_bounded_http_body(cr_resp, 256 * 1024).await?;
    if !cr_status.is_success() {
        return Err(format!(
            "pbidedicated clusterResolve failed (HTTP {}): {}",
            cr_status.as_u16(),
            truncate_snippet(&String::from_utf8_lossy(&cr_bytes), 240)
        ));
    }
    let cr_json: Value = serde_json::from_slice(&cr_bytes)
        .map_err(|e| format!("Invalid JSON from clusterResolve: {}", e))?;
    let cluster_fqdn = cr_json
        .get("clusterFQDN")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "clusterResolve response missing clusterFQDN.".to_string())?;
    let core_server_name = cr_json
        .get("coreServerName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let final_xmla_url = format!("https://{}/webapi/xmla", cluster_fqdn);
    validate_microsoft_https_url(&final_xmla_url)?;

    Ok(ResolvedXmlaConnection {
        endpoint_url: final_xmla_url,
        catalog: as_catalog,
        database_id: as_database_id,
        auth_header: format!("MwcToken {}", mwc_token),
        xmla_server: core_server_name,
    })
}

/// Extract `<region>.pbidedicated.windows.net` from a Power BI `capacityUri` such as
/// `pbidedicated://australiasoutheast.pbidedicated.windows.net/<capacity-guid>`.
fn extract_pbidedicated_host(capacity_uri: &str) -> Option<String> {
    let trimmed = capacity_uri.trim();
    let rest = trimmed
        .strip_prefix("pbidedicated://")
        .or_else(|| trimmed.strip_prefix("PBIDEDICATED://"))
        .or_else(|| trimmed.strip_prefix("https://"))?;
    let host = rest.split('/').next()?.trim().to_ascii_lowercase();
    if host.ends_with(".pbidedicated.windows.net")
        && !host.contains(['@', '?', '#', '\\', ':'])
        && host.len() > ".pbidedicated.windows.net".len()
    {
        Some(host)
    } else {
        None
    }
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
    fn fabric_xmla_ids_do_not_fall_through_to_display_names() {
        let id = uuid::Uuid::new_v4().to_string();
        let workspaces = [
            serde_json::json!({"id": "unrelated", "name": id}),
            serde_json::json!({"id": id, "name": "Sales"}),
            serde_json::json!({"id": "other", "name": "sales"}),
        ];
        assert_eq!(xmla_workspace(&workspaces, &id).unwrap()["name"], "Sales");
        assert!(xmla_workspace(&workspaces, "Sales").is_err());
        assert_eq!(xmla_workspace(&workspaces[..2], "sales").unwrap()["id"], id);
        let error = xmla_workspace(&workspaces[..1], &id).unwrap_err();
        assert!(error.contains("tenant") && !error.contains(&id));
    }

    #[test]
    fn detects_expired_session_faults_for_auto_recovery() {
        assert!(is_expired_session_fault(
            "The session with ID 'abc' was not found or has expired."
        ));
        assert!(is_expired_session_fault("Session closed due to idle timeout."));
        assert!(!is_expired_session_fault("Syntax error in EVALUATE statement."));
    }

    #[test]
    fn extracts_regional_pbidedicated_host_from_capacity_uri() {
        assert_eq!(
            extract_pbidedicated_host(
                "pbidedicated://australiasoutheast.pbidedicated.windows.net/00000000-1111-2222-3333-444444444444"
            )
            .as_deref(),
            Some("australiasoutheast.pbidedicated.windows.net")
        );
        assert!(extract_pbidedicated_host("pbidedicated://evil.example/123").is_none());
        assert!(extract_pbidedicated_host("").is_none());
    }
}
