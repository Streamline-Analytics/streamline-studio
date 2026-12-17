//! Phase 3: Pure-Rust Local Power BI Desktop (`msmdsrv.exe`) Discovery & TCP Client
//! implementing `[MS-SSAS-T]` DIME framing + `[MS-BINXML]` Binary XML decoding.
//!
//! Zero `.NET` / zero `AdomdClient` DLLs — works cleanly under Windows Smart App Control.
//! Auto-discovers open `.pbix`/`.pbip` Power BI Desktop Analysis Services workspaces from
//! both classic MSI and Microsoft Store `%LOCALAPPDATA%` paths.

use crate::models::{DaxResultSet, LocalPbiInstance};
use crate::safety::escape_xml;
use crate::xml_parse::{parse_xmla_soap_response, result_set_to_maps};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const XMLA_NS: &str = "urn:schemas-microsoft-com:xml-analysis";
const SOAP_ENV_NS: &str = "http://schemas.xmlsoap.org/soap/envelope/";

// ---------------- Local Power BI Desktop Instance Discovery ----------------

/// Discover running local Power BI Desktop Analysis Services (`msmdsrv.exe`) instances.
/// Checks both classic installer and Microsoft Store `AnalysisServicesWorkspaces` locations.
pub fn discover_local_pbi_instances() -> Vec<LocalPbiInstance> {
    let mut roots: Vec<PathBuf> = Vec::new();

    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(&local_app_data);
        // Classic EXE / MSI Power BI Desktop
        roots.push(
            base.join("Microsoft")
                .join("Power BI Desktop")
                .join("AnalysisServicesWorkspaces"),
        );
        // Microsoft Store MSIX Power BI Desktop
        roots.push(
            base.join("Packages")
                .join("Microsoft.MicrosoftPowerBIDesktop_8wekyb3d8bbwe")
                .join("LocalCache")
                .join("Local")
                .join("Microsoft")
                .join("Power BI Desktop")
                .join("AnalysisServicesWorkspaces"),
        );
        // Power BI Desktop Report Server edition
        roots.push(
            base.join("Microsoft")
                .join("Power BI Desktop SSRS")
                .join("AnalysisServicesWorkspaces"),
        );
    }

    discover_instances_in_roots(&roots)
}

/// Pure helper scanning given workspace root directories for `msmdsrv.port.txt` (testable on all OSes).
pub fn discover_instances_in_roots(roots: &[PathBuf]) -> Vec<LocalPbiInstance> {
    let mut instances = Vec::new();

    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let ws_dir = entry.path();
            if !ws_dir.is_dir() {
                continue;
            }
            let data_dir = ws_dir.join("Data");
            let port_file = data_dir.join("msmdsrv.port.txt");
            if let Some(port) = read_msmdsrv_port_file(&port_file) {
                let pid = read_msmdsrv_pid_file(&data_dir.join("msmdsrv.pid"));
                let folder_name = ws_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Power BI Desktop")
                    .to_string();
                instances.push(LocalPbiInstance {
                    port,
                    workspace_dir: ws_dir.to_string_lossy().to_string(),
                    instance_name: format!("Power BI Desktop (localhost:{}) [{}]", port, folder_name),
                    pid,
                    database_name: None,
                });
            }
        }
    }

    instances.sort_by_key(|i| i.port);
    instances.dedup_by_key(|i| i.port);
    instances
}

/// Read Power BI Desktop's `msmdsrv.port.txt` (which Windows writes in UTF-16LE, sometimes with BOM,
/// or UTF-8 in tests).
pub fn read_msmdsrv_port_file(path: &Path) -> Option<u16> {
    let bytes = read_small_non_symlink(path, 1024)?;
    let text = decode_utf16le_or_utf8(&bytes);
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    let port = digits.parse::<u16>().ok()?;
    if port > 0 {
        Some(port)
    } else {
        None
    }
}

fn read_msmdsrv_pid_file(path: &Path) -> Option<u32> {
    let bytes = read_small_non_symlink(path, 1024)?;
    let text = decode_utf16le_or_utf8(&bytes);
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok()
}

fn read_small_non_symlink(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    std::fs::read(path).ok()
}

pub fn decode_utf16le_or_utf8(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    // Heuristic for BOM-less UTF-16LE (every second byte is 0x00 for ASCII digits)
    if bytes.len() >= 4 && bytes.len().is_multiple_of(2) && bytes[1] == 0x00 {
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    String::from_utf8_lossy(bytes).to_string()
}

// ---------------- [MS-SSAS-T] DIME Framing ----------------

/// `[MS-SSAS-T]` DIME record used by Analysis Services TCP binary transport (`msmdsrv.exe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimeRecord {
    pub message_begin: bool,
    pub message_end: bool,
    pub chunked: bool,
    /// 0x01 = MediaType, 0x02 = AbsoluteURI
    pub type_format: u8,
    pub id: String,
    pub content_type: String,
    pub payload: Vec<u8>,
}

impl DimeRecord {
    /// Encode a `[MS-SSAS-T]` DIME record with 4-byte boundary padding per the Microsoft spec.
    pub fn encode(&self) -> Vec<u8> {
        let id_bytes = self.id.as_bytes();
        let type_bytes = self.content_type.as_bytes();
        let data_len = self.payload.len();

        let mut out = Vec::with_capacity(12 + id_bytes.len() + type_bytes.len() + data_len + 12);

        // Byte 0: VERSION (5 bits = 00001) | MB | ME | CF
        let b0: u8 = (1u8 << 3)
            | (if self.message_begin { 0x04 } else { 0 })
            | (if self.message_end { 0x02 } else { 0 })
            | (if self.chunked { 0x01 } else { 0 });
        // Byte 1: TYPE_T (4 bits) | RESERVED (4 bits = 0)
        let b1: u8 = (self.type_format & 0x0F) << 4;

        out.push(b0);
        out.push(b1);
        out.extend_from_slice(&0u16.to_be_bytes()); // OPTIONS_LENGTH
        out.extend_from_slice(&(id_bytes.len() as u16).to_be_bytes()); // ID_LENGTH
        out.extend_from_slice(&(type_bytes.len() as u16).to_be_bytes()); // TYPE_LENGTH
        out.extend_from_slice(&(data_len as u32).to_be_bytes()); // DATA_LENGTH

        out.extend_from_slice(id_bytes);
        pad4(&mut out, id_bytes.len());
        out.extend_from_slice(type_bytes);
        pad4(&mut out, type_bytes.len());
        out.extend_from_slice(&self.payload);
        pad4(&mut out, data_len);

        out
    }

    /// Read one DIME record from an async stream.
    pub async fn read_from<R: AsyncReadExt + Unpin>(reader: &mut R) -> Result<Self, String> {
        let mut hdr = [0u8; 12];
        reader
            .read_exact(&mut hdr)
            .await
            .map_err(|e| format!("DIME header read error: {}", e))?;

        let version = hdr[0] >> 3;
        if version != 1 {
            return Err(format!("Unsupported DIME version {} (expected 1).", version));
        }
        let message_begin = (hdr[0] & 0x04) != 0;
        let message_end = (hdr[0] & 0x02) != 0;
        let chunked = (hdr[0] & 0x01) != 0;
        let type_format = hdr[1] >> 4;

        let opt_len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
        let id_len = u16::from_be_bytes([hdr[4], hdr[5]]) as usize;
        let type_len = u16::from_be_bytes([hdr[6], hdr[7]]) as usize;
        let data_len = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;

        if data_len > 128 * 1024 * 1024 {
            return Err(format!("Refused oversized DIME record ({} bytes).", data_len));
        }

        if opt_len > 0 {
            read_padded(reader, opt_len).await?;
        }
        let id_bytes = read_padded(reader, id_len).await?;
        let type_bytes = read_padded(reader, type_len).await?;
        let payload = read_padded(reader, data_len).await?;

        Ok(Self {
            message_begin,
            message_end,
            chunked,
            type_format,
            id: String::from_utf8_lossy(&id_bytes).to_string(),
            content_type: String::from_utf8_lossy(&type_bytes).to_string(),
            payload,
        })
    }
}

fn pad4(buf: &mut Vec<u8>, unpadded_len: usize) {
    let rem = unpadded_len % 4;
    if rem != 0 {
        for _ in 0..(4 - rem) {
            buf.push(0);
        }
    }
}

async fn read_padded<R: AsyncReadExt + Unpin>(reader: &mut R, len: usize) -> Result<Vec<u8>, String> {
    let mut data = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut data)
            .await
            .map_err(|e| format!("DIME field read error: {}", e))?;
    }
    let rem = len % 4;
    if rem != 0 {
        let mut pad = [0u8; 3];
        reader
            .read_exact(&mut pad[..4 - rem])
            .await
            .map_err(|e| format!("DIME padding read error: {}", e))?;
    }
    Ok(data)
}

// ---------------- [MS-BINXML] Binary XML Token Decoder ----------------

/// Decode `[MS-BINXML]` Binary XML (`0xDF 0xFF` signature) into standard UTF-8 XML text,
/// or pass through plain UTF-8/UTF-16LE XML unchanged.
///
/// Implements the core `[MS-BINXML]` token table (SQL Server / Analysis Services binary XML):
/// - `0xF0` TokenNameDef (UTF-16LE string name definition assigned sequential ID)
/// - `0xF8` ElementStart (QName ID)
/// - `0xF7` ElementEnd
/// - `0xF6` Attribute (QName ID)
/// - `0xF5` Text (UTF-16LE)
/// - `0x11` String value (length-prefixed UTF-16LE)
/// - `0x05` / `0x06` / `0x0B` / `0x0C` typed scalar values
pub fn decode_binxml_or_utf8(raw: &[u8]) -> Result<String, String> {
    // Plain UTF-8 XML
    if raw.starts_with(b"<") || raw.starts_with(&[0xEF, 0xBB, 0xBF, b'<']) {
        let slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
        return Ok(String::from_utf8_lossy(slice).to_string());
    }
    // Plain UTF-16LE XML
    if raw.len() >= 2 && ((raw[0] == 0xFF && raw[1] == 0xFE) || (raw[0] == b'<' && raw[1] == 0x00)) {
        return Ok(decode_utf16le_or_utf8(raw));
    }

    // Binary XML signature: 0xDF 0xFF <version> <codepage_u16>
    if raw.len() < 5 || raw[0] != 0xDF || raw[1] != 0xFF {
        // Fallback: best-effort UTF-8
        return Ok(String::from_utf8_lossy(raw).to_string());
    }

    const MAX_NAMES: usize = 16_384;
    const MAX_NAME_LEN: usize = 512;
    const MAX_DEPTH: usize = 128;
    const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

    let mut pos = 5usize; // skip 0xDF 0xFF version(1) codepage(2)
    let mut names: Vec<String> = vec![String::new()]; // 1-based token IDs
    let mut elem_stack: Vec<String> = Vec::new();
    let mut out = String::with_capacity((raw.len() * 2).min(65_536));
    let mut in_open_tag = false;

    while pos < raw.len() {
        if out.len() > MAX_OUTPUT_BYTES {
            return Err("BINXML output exceeded 64 MB safety limit.".to_string());
        }
        let tok = raw[pos];
        pos += 1;

        match tok {
            // Name definition: 0xF0 <mbint len> <UTF-16LE chars>
            0xF0 => {
                if names.len() >= MAX_NAMES {
                    return Err("BINXML name table exceeded safety limit.".to_string());
                }
                let char_len = read_mbint(raw, &mut pos)?;
                if char_len > MAX_NAME_LEN {
                    return Err("BINXML element/attribute name exceeded length limit.".to_string());
                }
                let name = read_utf16le_chars(raw, &mut pos, char_len)?;
                if !is_valid_xml_qname(&name) {
                    return Err(format!("Refused invalid BINXML QName '{}'.", name));
                }
                names.push(name);
            }
            // Start Element: 0xF8 <mbint name_id>
            0xF8 => {
                if elem_stack.len() >= MAX_DEPTH {
                    return Err("BINXML element nesting exceeded depth limit.".to_string());
                }
                if in_open_tag {
                    out.push('>');
                }
                let id = read_mbint(raw, &mut pos)?;
                let name = names
                    .get(id)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("tag_{}", id));
                out.push('<');
                out.push_str(&name);
                elem_stack.push(name);
                in_open_tag = true;
            }
            // Attribute: 0xF6 <mbint name_id>
            0xF6 => {
                let id = read_mbint(raw, &mut pos)?;
                let name = names
                    .get(id)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| format!("attr_{}", id));
                out.push(' ');
                out.push_str(&name);
                out.push_str("=\"");
                if pos < raw.len() {
                    let val = read_binxml_value(raw, &mut pos)?;
                    out.push_str(&escape_xml(&val));
                }
                out.push('"');
            }
            // End Attributes / Element content begins: 0xF5 (or EndElement 0xF7)
            0xF7 => {
                let name = elem_stack.pop().unwrap_or_default();
                if in_open_tag {
                    out.push_str("/>");
                    in_open_tag = false;
                } else {
                    out.push_str("</");
                    out.push_str(&name);
                    out.push('>');
                }
            }
            // Text / Value tokens inside element
            0x11 | 0x0E | 0x05 | 0x06 | 0x07 | 0x08 | 0x09 | 0x0A | 0x0B | 0x0C => {
                if in_open_tag {
                    out.push('>');
                    in_open_tag = false;
                }
                pos -= 1; // let read_binxml_value consume the type byte
                let val = read_binxml_value(raw, &mut pos)?;
                out.push_str(&escape_xml(&val));
            }
            // End-of-stream / padding / extension markers
            0xFF | 0x00 => break,
            _ => {
                // Skip unknown metadata marker safely
            }
        }
    }

    if in_open_tag {
        out.push('>');
    }
    while let Some(name) = elem_stack.pop() {
        out.push_str("</");
        out.push_str(&name);
        out.push('>');
    }

    Ok(out)
}

fn read_mbint(buf: &[u8], pos: &mut usize) -> Result<usize, String> {
    let mut val: usize = 0;
    let mut shift = 0u32;
    loop {
        if *pos >= buf.len() {
            return Err("Truncated BINXML multi-byte integer.".to_string());
        }
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as usize) << shift;
        if (b & 0x80) == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift > 28 {
            return Err("Overflow in BINXML multi-byte integer.".to_string());
        }
    }
}

fn is_valid_xml_qname(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn read_utf16le_chars(buf: &[u8], pos: &mut usize, char_count: usize) -> Result<String, String> {
    let byte_len = char_count
        .checked_mul(2)
        .ok_or_else(|| "BINXML UTF-16LE length overflow.".to_string())?;
    let end = pos
        .checked_add(byte_len)
        .ok_or_else(|| "BINXML UTF-16LE offset overflow.".to_string())?;
    if end > buf.len() {
        return Err("Truncated BINXML UTF-16LE string.".to_string());
    }
    let slice = &buf[*pos..end];
    *pos = end;
    let u16s: Vec<u16> = slice
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Ok(String::from_utf16_lossy(&u16s))
}

fn read_binxml_value(buf: &[u8], pos: &mut usize) -> Result<String, String> {
    if *pos >= buf.len() {
        return Ok(String::new());
    }
    let ty = buf[*pos];
    *pos += 1;
    match ty {
        // 0x11 = SQL_NVARCHAR (mbint char_len + UTF-16LE)
        0x11 => {
            let n = read_mbint(buf, pos)?;
            read_utf16le_chars(buf, pos, n)
        }
        // 0x05 = INT32
        0x05 if *pos + 4 <= buf.len() => {
            let v = i32::from_le_bytes([buf[*pos], buf[*pos + 1], buf[*pos + 2], buf[*pos + 3]]);
            *pos += 4;
            Ok(v.to_string())
        }
        // 0x06 = INT64
        0x06 if *pos + 8 <= buf.len() => {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&buf[*pos..*pos + 8]);
            *pos += 8;
            Ok(i64::from_le_bytes(arr).to_string())
        }
        // 0x08 = FLOAT64
        0x08 if *pos + 8 <= buf.len() => {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&buf[*pos..*pos + 8]);
            *pos += 8;
            Ok(f64::from_le_bytes(arr).to_string())
        }
        // 0x0B = BOOL
        0x0B if *pos < buf.len() => {
            let b = buf[*pos] != 0;
            *pos += 1;
            Ok(b.to_string())
        }
        _ => Ok(String::new()),
    }
}

// ---------------- Local Power BI Desktop TCP Client ----------------

/// Pure-Rust TCP XMLA client for local Power BI Desktop (`127.0.0.1:<port>`).
/// Strictly bound to loopback (`127.0.0.1`) so it can never be abused for remote SSRF.
pub struct LocalPbiTcpClient {
    port: u16,
    pub catalog: String,
    stream: TcpStream,
    pub session_id: Option<String>,
}

impl LocalPbiTcpClient {
    /// Connect to a local Power BI Desktop `msmdsrv.exe` TCP port on `127.0.0.1`.
    pub async fn connect(port: u16, catalog: &str) -> Result<Self, String> {
        if port == 0 {
            return Err("Invalid local Power BI Desktop port (0).".to_string());
        }
        let addr = format!("127.0.0.1:{}", port);
        let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
            .await
            .map_err(|_| format!("Timed out connecting to local Power BI Desktop at {}", addr))?
            .map_err(|e| format!("Failed connecting to local Power BI Desktop at {}: {}", addr, e))?;

        let mut client = Self {
            port,
            catalog: catalog.trim().to_string(),
            stream,
            session_id: None,
        };

        // Perform [MS-SSAS-T] plain-XML transport negotiation
        client.negotiate_transport().await?;
        Ok(client)
    }

    async fn negotiate_transport(&mut self) -> Result<(), String> {
        let caps = r#"<TransportCapabilities xmlns="http://schemas.microsoft.com/analysisservices/2003/ext"><ProtocolVersion>1.0</ProtocolVersion><Compression>None</Compression><Encryption>None</Encryption></TransportCapabilities>"#;
        let rec = DimeRecord {
            message_begin: true,
            message_end: true,
            chunked: false,
            type_format: 0x02,
            id: String::new(),
            content_type: "http://schemas.microsoft.com/analysisservices/2003/ext/sx".to_string(),
            payload: caps.as_bytes().to_vec(),
        };
        self.stream
            .write_all(&rec.encode())
            .await
            .map_err(|e| format!("Local PBI Desktop handshake write failed (port {}): {}", self.port, e))?;

        // Read response frame (msmdsrv acknowledges capabilities or returns initial frame)
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            DimeRecord::read_from(&mut self.stream),
        )
        .await;
        Ok(())
    }

    /// Execute a DAX query or `$SYSTEM.*` DMV against local Power BI Desktop.
    pub async fn execute_statement(
        &mut self,
        statement: &str,
        max_rows: usize,
    ) -> Result<Vec<DaxResultSet>, String> {
        let stmt_esc = escape_xml(statement);
        let cat_xml = if self.catalog.is_empty() {
            String::new()
        } else {
            format!("<Catalog>{}</Catalog>", escape_xml(&self.catalog))
        };
        let header = match &self.session_id {
            Some(sid) => format!(
                r#"<soap:Header><Session xmlns="{XMLA_NS}" SessionId="{}" /></soap:Header>"#,
                escape_xml(sid)
            ),
            None => format!(r#"<soap:Header><BeginSession xmlns="{XMLA_NS}" /></soap:Header>"#),
        };
        let envelope = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  {header}
  <soap:Body>
    <Execute xmlns="{XMLA_NS}">
      <Command><Statement>{stmt_esc}</Statement></Command>
      <Properties><PropertyList>{cat_xml}<Format>Tabular</Format><Content>SchemaData</Content></PropertyList></Properties>
    </Execute>
  </soap:Body>
</soap:Envelope>"#
        );

        let xml_resp = self.send_dime_xmla(&envelope).await?;
        let parsed = parse_xmla_soap_response(&xml_resp, max_rows)?;
        if let Some(sid) = parsed.session_id {
            self.session_id = Some(sid);
        }
        if let Some(fault) = parsed.fault {
            return Err(fault);
        }
        Ok(parsed.result_sets)
    }

    /// List catalogs (auto-discovers the GUID-named tabular database inside the open `.pbix`/`.pbip`).
    pub async fn list_catalogs(&mut self) -> Result<Vec<String>, String> {
        let envelope = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{SOAP_ENV_NS}">
  <soap:Header><BeginSession xmlns="{XMLA_NS}" /></soap:Header>
  <soap:Body>
    <Discover xmlns="{XMLA_NS}">
      <RequestType>DBSCHEMA_CATALOGS</RequestType>
      <Restrictions><RestrictionList /></Restrictions>
      <Properties><PropertyList><Format>Tabular</Format></PropertyList></Properties>
    </Discover>
  </soap:Body>
</soap:Envelope>"#
        );
        let xml_resp = self.send_dime_xmla(&envelope).await?;
        let parsed = parse_xmla_soap_response(&xml_resp, 100)?;
        if let Some(sid) = parsed.session_id {
            self.session_id = Some(sid);
        }
        if let Some(fault) = parsed.fault {
            return Err(fault);
        }
        let mut names = Vec::new();
        if let Some(rs) = parsed.result_sets.first() {
            for m in result_set_to_maps(rs) {
                if let Some(c) = m.get("CATALOG_NAME") {
                    if !c.is_empty() {
                        names.push(c.clone());
                    }
                }
            }
        }
        Ok(names)
    }

    async fn send_dime_xmla(&mut self, soap_xml: &str) -> Result<String, String> {
        let rec = DimeRecord {
            message_begin: true,
            message_end: true,
            chunked: false,
            type_format: 0x01,
            id: String::new(),
            content_type: "text/xml".to_string(),
            payload: soap_xml.as_bytes().to_vec(),
        };
        self.stream
            .write_all(&rec.encode())
            .await
            .map_err(|e| format!("Local PBI Desktop TCP write failed: {}", e))?;

        // Reassemble multi-chunk DIME response under a single total deadline & 64 MB cumulative cap
        const MAX_TOTAL_DIME_BYTES: usize = 64 * 1024 * 1024;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let mut full_payload = Vec::new();
        loop {
            let chunk = tokio::time::timeout_at(deadline, DimeRecord::read_from(&mut self.stream))
                .await
                .map_err(|_| {
                    "Timed out waiting for local Power BI Desktop XMLA response.".to_string()
                })??;

            if full_payload.len().saturating_add(chunk.payload.len()) > MAX_TOTAL_DIME_BYTES {
                return Err("Local Power BI Desktop DIME response exceeded 64 MB limit.".to_string());
            }
            full_payload.extend_from_slice(&chunk.payload);
            if chunk.message_end && !chunk.chunked {
                break;
            }
        }

        decode_binxml_or_utf8(&full_payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dime_record_round_trips_with_4byte_padding() {
        let rec = DimeRecord {
            message_begin: true,
            message_end: true,
            chunked: false,
            type_format: 0x01,
            id: "r1".into(),
            content_type: "text/xml".into(),
            payload: b"<Envelope/>".to_vec(),
        };
        let encoded = rec.encode();
        assert_eq!(encoded.len() % 4, 0);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let decoded = rt.block_on(async {
            let mut cursor = std::io::Cursor::new(encoded);
            DimeRecord::read_from(&mut cursor).await.unwrap()
        });
        assert_eq!(decoded, rec);
    }

    #[test]
    fn decodes_ms_binxml_token_stream_to_xml() {
        // Construct a valid [MS-BINXML] stream: <row><Val>42</Val></row>
        let mut bin: Vec<u8> = vec![0xDF, 0xFF, 0x01, 0xB0, 0x04];
        // Name 1: "row"
        bin.push(0xF0);
        bin.push(3);
        for c in "row".encode_utf16() {
            bin.extend_from_slice(&c.to_le_bytes());
        }
        // Name 2: "Val"
        bin.push(0xF0);
        bin.push(3);
        for c in "Val".encode_utf16() {
            bin.extend_from_slice(&c.to_le_bytes());
        }
        // <row>
        bin.push(0xF8);
        bin.push(1);
        // <Val>42</Val>
        bin.push(0xF8);
        bin.push(2);
        bin.push(0x05); // INT32
        bin.extend_from_slice(&42i32.to_le_bytes());
        bin.push(0xF7);
        // </row>
        bin.push(0xF7);
        bin.push(0xFF);

        let xml = decode_binxml_or_utf8(&bin).unwrap();
        assert_eq!(xml, "<row><Val>42</Val></row>");
    }

    #[test]
    fn discovers_utf16le_msmdsrv_port_files() {
        let root = std::env::temp_dir().join(format!("pbi_ws_test_{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("AnalysisServicesWorkspace12345").join("Data");
        std::fs::create_dir_all(&data_dir).unwrap();

        // Write UTF-16LE with BOM like Windows Power BI Desktop does
        let mut port_bytes = vec![0xFF, 0xFE];
        for c in "54321".encode_utf16() {
            port_bytes.extend_from_slice(&c.to_le_bytes());
        }
        std::fs::write(data_dir.join("msmdsrv.port.txt"), port_bytes).unwrap();
        std::fs::write(data_dir.join("msmdsrv.pid"), b"9988").unwrap();

        let found = discover_instances_in_roots(std::slice::from_ref(&root));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].port, 54321);
        assert_eq!(found[0].pid, Some(9988));

        let _ = std::fs::remove_dir_all(&root);
    }
}
