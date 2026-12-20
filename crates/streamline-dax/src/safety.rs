//! Adversarial safety guardrails for `streamline-dax`:
//! - Strict HTTPS XMLA endpoint allowlist (domain-only, port 443, redirect-safe)
//! - Strict XML escaping for SOAP envelopes, Catalog names, DAX & ClearCache payloads
//! - UTF-8-safe Read-only DAX / DMV validator (blocks TMSL/XMLA/MDX write DDL)
//! - Safe GUID, identifier, refresh-type, and `.vpax` path validators

use std::path::{Component, Path};
use url::{Host, Url};
use uuid::Uuid;

/// Allowed remote HTTPS host suffixes for XMLA / Power BI / Fabric / Azure AS endpoints.
const ALLOWED_HTTPS_SUFFIXES: &[&str] = &[
    ".analysis.windows.net",
    ".powerbi.com",
    ".fabric.microsoft.com",
    ".asazure.windows.net",
    ".pbidedicated.windows.net",
];

const ALLOWED_EXACT_HOSTS: &[&str] = &[
    "api.powerbi.com",
    "api.fabric.microsoft.com",
    "analysis.windows.net",
];

/// Validate a remote XMLA or Power BI REST HTTPS URL before attaching a Bearer token.
/// Rejects non-HTTPS, non-443 ports, credentials-in-URL, IPv4/IPv6 literals, and non-Microsoft hosts.
pub fn validate_microsoft_https_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).map_err(|e| format!("Invalid URL '{}': {}", trimmed, e))?;

    if parsed.scheme() != "https" {
        return Err(format!(
            "Refused non-HTTPS endpoint '{}' (only HTTPS Microsoft XMLA/Power BI endpoints are allowed).",
            trimmed
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Refused URL containing embedded credentials.".to_string());
    }
    if let Some(port) = parsed.port() {
        if port != 443 {
            return Err(format!(
                "Refused non-443 port {} on Microsoft endpoint '{}'.",
                port, trimmed
            ));
        }
    }

    let domain = match parsed.host() {
        Some(Host::Domain(d)) => d.to_ascii_lowercase(),
        Some(Host::Ipv4(_)) | Some(Host::Ipv6(_)) => {
            return Err(format!(
                "Refused raw IP endpoint '{}' for Bearer token authentication.",
                trimmed
            ));
        }
        None => return Err("Endpoint URL is missing a host.".to_string()),
    };

    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return Err(format!("Refused malformed hostname '{}'.", domain));
    }

    let allowed = ALLOWED_EXACT_HOSTS.iter().any(|h| domain == *h)
        || ALLOWED_HTTPS_SUFFIXES.iter().any(|sfx| domain.ends_with(sfx));

    if !allowed {
        return Err(format!(
            "Refused untrusted XMLA/Power BI host '{}'. Only Microsoft Fabric, Power BI, and Azure Analysis Services hosts are permitted.",
            domain
        ));
    }

    Ok(parsed)
}

/// Build a `reqwest::Client` whose redirect policy validates EVERY redirect hop against
/// `validate_microsoft_https_url` so redirects can never downgrade HTTPS or exfiltrate Bearer tokens.
pub fn build_safe_microsoft_http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects on Microsoft XMLA/Power BI endpoint.");
        }
        let next = attempt.url().as_str();
        match validate_microsoft_https_url(next) {
            Ok(_) => attempt.follow(),
            Err(e) => attempt.error(e),
        }
    });

    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .redirect(policy)
        .build()
        .map_err(|e| format!("HTTP client init failed: {}", e))
}

/// Read an HTTP response body with a strict byte cap so an unexpectedly huge XMLA/JSON payload
/// can never OOM the host process.
pub async fn read_bounded_http_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(cl) = resp.content_length() {
        if cl as usize > max_bytes {
            return Err(format!(
                "Refused response body exceeding safety limit ({} bytes > {} bytes).",
                cl, max_bytes
            ));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed reading HTTP response chunk: {}", e))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "Response body exceeded safety limit ({} bytes). Narrow the query with TOPN() or filters.",
                max_bytes
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Strictly validate a Power BI Workspace or Dataset GUID before interpolating into REST paths.
pub fn validate_guid(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let parsed = Uuid::parse_str(trimmed)
        .map_err(|_| format!("Invalid {} GUID '{}'. Expected a canonical UUID.", label, trimmed))?;
    Ok(parsed.to_string())
}

/// Strictly escape text for safe embedding inside XMLA SOAP text nodes or attributes.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\u{0000}'..='\u{0008}' | '\u{000B}' | '\u{000C}' | '\u{000E}'..='\u{001F}' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// UTF-8-safe DAX comment & literal masker:
/// - Strips leading UTF-8 BOM (`\u{FEFF}`)
/// - Strips `--`, `//`, and `/* ... */` comments
/// - Replaces `'table'`, `"string"`, and `[col]]name]` literal bodies with spaces so
///   safety keyword checks cannot be spoofed or confused by string contents.
pub fn strip_dax_comments_and_literals(input: &str) -> String {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut out = String::with_capacity(input.len());

    while i < len {
        let c = chars[i];

        // Single-line comments: -- or //
        if i + 1 < len && ((c == '-' && chars[i + 1] == '-') || (c == '/' && chars[i + 1] == '/')) {
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }

        // Block comment: /* ... */
        if i + 1 < len && c == '/' && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push(' ');
            continue;
        }

        // Single-quoted table literal ('Table''s Name')
        if c == '\'' {
            i += 1;
            while i < len {
                if chars[i] == '\'' {
                    if i + 1 < len && chars[i + 1] == '\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(" '' ");
            continue;
        }

        // Double-quoted string literal ("foo""bar")
        if c == '"' {
            i += 1;
            while i < len {
                if chars[i] == '"' {
                    if i + 1 < len && chars[i + 1] == '"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(" \"\" ");
            continue;
        }

        // Bracketed column/measure reference ([Amount]]Net])
        if c == '[' {
            i += 1;
            while i < len {
                if chars[i] == ']' {
                    if i + 1 < len && chars[i + 1] == ']' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(" [] ");
            continue;
        }

        out.push(c);
        i += 1;
    }
    out
}

/// Returns `Ok(())` if `query` is strictly a single read-only DAX query (`EVALUATE` / `DEFINE ... EVALUATE`)
/// or a read-only Analysis Services DMV query (`SELECT ... FROM $SYSTEM.<DMV>`).
/// Blocks TMSL JSON mutations, XMLA commands, multi-statement `;` batches, and DDL/MDX mutation verbs.
pub fn validate_read_only_dax(query: &str) -> Result<(), String> {
    let cleaned = strip_dax_comments_and_literals(query);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("DAX query is empty.".to_string());
    }

    if trimmed.starts_with('{') || trimmed.starts_with('<') {
        return Err(
            "Blocked TMSL/XMLA command payload in read-only mode. Only EVALUATE / DEFINE DAX queries and $SYSTEM.* DMVs are permitted."
                .to_string(),
        );
    }

    // Reject multi-statement semicolon chains outside literals (allow single optional trailing semicolon)
    let without_trailing_semi = trimmed.trim_end_matches(';').trim();
    if without_trailing_semi.contains(';') {
        return Err("Blocked multi-statement semicolon batch in read-only DAX mode.".to_string());
    }

    let tokens: Vec<String> = without_trailing_semi
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '$' && c != '.')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
        .collect();

    let Some(first) = tokens.first().map(String::as_str) else {
        return Err("DAX query is empty.".to_string());
    };

    const FORBIDDEN_VERBS: &[&str] = &[
        "DROP", "CREATE", "ALTER", "DELETE", "UPDATE", "INSERT", "MERGE", "REFRESH",
        "CLEAR", "BACKUP", "RESTORE", "CALL", "EXEC", "EXECUTE", "GRANT", "REVOKE",
        "DRILLTHROUGH", "ATTACH", "DETACH",
    ];
    for tok in &tokens {
        if FORBIDDEN_VERBS.contains(&tok.as_str()) {
            return Err(format!(
                "Blocked forbidden write/DDL keyword '{}' in read-only DAX mode.",
                tok
            ));
        }
    }

    match first {
        "EVALUATE" | "DEFINE" => Ok(()),
        "SELECT" => {
            // Structurally require `FROM $SYSTEM.<NAME>` outside string literals
            let has_from_system = tokens.windows(2).any(|w| {
                w[0] == "FROM"
                    && w[1].starts_with("$SYSTEM.")
                    && w[1].len() > "$SYSTEM.".len()
            });
            if has_from_system {
                Ok(())
            } else {
                Err("SELECT statements in DAX mode must query an Analysis Services DMV (`SELECT ... FROM $SYSTEM.<DMV>`).".to_string())
            }
        }
        other => Err(format!(
            "Blocked non-read-only statement starting with '{}'. Expected EVALUATE, DEFINE, or SELECT ... FROM $SYSTEM.*.",
            other
        )),
    }
}

/// Validate a Semantic Model object name (catalog, table, partition) before embedding in TMSL/XMLA.
pub fn validate_model_object_name(name: &str, label: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(format!("{} name cannot be empty.", label));
    }
    if trimmed.len() > 256 {
        return Err(format!("{} name exceeds 256 characters.", label));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(format!("{} name contains illegal control characters.", label));
    }
    Ok(trimmed.to_string())
}

/// Normalize and validate TMSL / Power BI refresh type, preserving canonical camelCase.
pub fn normalize_refresh_type(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "full" => Ok("full"),
        "automatic" => Ok("automatic"),
        "dataonly" => Ok("dataOnly"),
        "calculate" => Ok("calculate"),
        "clearvalues" => Ok("clearValues"),
        "defragment" => Ok("defragment"),
        other => Err(format!(
            "Invalid refresh type '{}'. Allowed: full, automatic, dataOnly, calculate, clearValues, defragment.",
            other
        )),
    }
}

/// Validate `.vpax` export destination path:
/// - Requires `.vpax` extension (case-insensitive)
/// - Rejects `..` parent traversal segments
/// - Rejects overwriting symlinks or existing directories
pub fn validate_vpax_output_path(path: &Path) -> Result<(), String> {
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err("Refused .vpax path containing '..' parent directory traversal.".to_string());
        }
    }
    let ext_ok = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("vpax"))
        .unwrap_or(false);
    if !ext_ok {
        return Err(format!(
            "Refused export path '{}': VertiPaq archives must use the '.vpax' file extension.",
            path.display()
        ));
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err("Refused writing .vpax archive through a symbolic link.".to_string());
        }
        if meta.is_dir() {
            return Err("Refused writing .vpax archive over a directory.".to_string());
        }
    }
    let mut ancestor = path.parent();
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() || dir.parent().is_none() {
            break;
        }
        #[cfg(target_os = "macos")]
        {
            if matches!(dir.to_str(), Some("/tmp") | Some("/var") | Some("/etc")) {
                ancestor = dir.parent();
                continue;
            }
        }
        if let Ok(meta) = std::fs::symlink_metadata(dir) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refused writing .vpax archive through symlinked directory '{}'.",
                    dir.display()
                ));
            }
        }
        ancestor = dir.parent();
    }
    Ok(())
}

/// Validates an input `.vpax` archive path before opening:
/// - Rejects parent traversal (`..`)
/// - Enforces `.vpax` extension (case-insensitive)
/// - Uses `symlink_metadata` (never follows symlinks; blocks FIFOs/sockets/devices)
/// - Enforces <= 256 MB file size
pub fn validate_vpax_input_path(path: &Path) -> Result<u64, String> {
    if path.as_os_str().is_empty() {
        return Err("VPAX file path cannot be empty.".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Invalid .vpax path: parent directory traversal ('..') is not allowed.".to_string());
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "vpax" {
        return Err(format!(
            "Invalid .vpax file '{}': expected a '.vpax' archive extension.",
            path.display()
        ));
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect .vpax file '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refused symlink .vpax path '{}'.", path.display()));
    }
    if !meta.is_file() {
        return Err(format!(
            "Refused non-regular file '{}' (expected a standard .vpax file).",
            path.display()
        ));
    }
    const MAX_VPAX_BYTES: u64 = 256 * 1024 * 1024;
    if meta.len() > MAX_VPAX_BYTES {
        return Err("Refused to open .vpax file larger than 256 MB.".to_string());
    }
    Ok(meta.len())
}

/// Validate HTML audit report output path:
/// - Requires `.html` or `.htm` extension (case-insensitive)
/// - Rejects `..` parent traversal segments
/// - Rejects symlinked ancestor directories, target symlinks, or existing directories
pub fn validate_html_output_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("HTML report output path cannot be empty.".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Refused HTML report path containing '..' parent directory traversal.".to_string());
    }
    let ext_ok = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
        .unwrap_or(false);
    if !ext_ok {
        return Err(format!(
            "Refused export path '{}': HTML reports must use the '.html' or '.htm' extension.",
            path.display()
        ));
    }
    // Check existing ancestors for symlinks (skip root `/`, plus macOS OS-level system symlinks `/tmp`, `/var`, `/etc`)
    let mut cur = path.parent();
    while let Some(anc) = cur {
        if anc.as_os_str().is_empty() || anc.parent().is_none() {
            break;
        }
        #[cfg(target_os = "macos")]
        {
            if matches!(anc.to_str(), Some("/tmp") | Some("/var") | Some("/etc")) {
                cur = anc.parent();
                continue;
            }
        }
        if let Ok(meta) = std::fs::symlink_metadata(anc) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Refused writing HTML report through symlinked parent directory '{}'.",
                    anc.display()
                ));
            }
        }
        cur = anc.parent();
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err("Refused writing HTML report through a symbolic link.".to_string());
        }
        if meta.is_dir() {
            return Err("Refused writing HTML report over a directory.".to_string());
        }
    }
    Ok(())
}

/// Validate a PBIP / TMDL input folder or `.tmdl` file path before scanning:
/// - Rejects empty paths & `..` parent traversal segments
/// - Uses `symlink_metadata` so the entry path itself cannot be a symlink
pub fn validate_tmdl_input_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("TMDL / PBIP path cannot be empty.".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Refused TMDL path containing '..' parent directory traversal.".to_string());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect TMDL path '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refused symlink TMDL path '{}'.", path.display()));
    }
    if meta.is_file() {
        let ext_ok = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case("tmdl") || e.eq_ignore_ascii_case("pbip"))
            .unwrap_or(false);
        if !ext_ok {
            return Err(format!(
                "Expected a .SemanticModel folder, definition directory, or .tmdl/.pbip file (got '{}').",
                path.display()
            ));
        }
    } else if !meta.is_dir() {
        return Err(format!("Refused non-directory/non-file TMDL path '{}'.", path.display()));
    }
    Ok(())
}

/// Validate a Power BI Report input path (`.Report` folder, PBIP project folder, `.pbip`, `.tmdl`, or `.pbix` file).
pub fn validate_report_input_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Report path cannot be empty.".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Refused report path containing '..' parent directory traversal.".to_string());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect report path '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refused symlink report path '{}'.", path.display()));
    }
    if meta.is_file() {
        let ext_ok = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| {
                e.eq_ignore_ascii_case("pbix")
                    || e.eq_ignore_ascii_case("pbip")
                    || e.eq_ignore_ascii_case("tmdl")
                    || e.eq_ignore_ascii_case("json")
            })
            .unwrap_or(false);
        if !ext_ok {
            return Err(format!(
                "Expected a .Report folder, .pbix, .pbip, or report.json file (got '{}').",
                path.display()
            ));
        }
    } else if !meta.is_dir() {
        return Err(format!("Refused non-directory/non-file report path '{}'.", path.display()));
    }
    Ok(())
}

/// Validate a local upstream code repository path (directory or single `.ipynb`/`.py`/`.sql`/`.json` file).
pub fn validate_repo_input_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Repository path cannot be empty.".to_string());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Refused repository path containing '..' parent directory traversal.".to_string());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect repository path '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() {
        return Err(format!("Refused symlink repository path '{}'.", path.display()));
    }
    if meta.is_file() {
        let ext_ok = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| {
                e.eq_ignore_ascii_case("ipynb")
                    || e.eq_ignore_ascii_case("py")
                    || e.eq_ignore_ascii_case("sql")
                    || e.eq_ignore_ascii_case("json")
            })
            .unwrap_or(false);
        if !ext_ok {
            return Err(format!(
                "Expected a repository folder or .ipynb/.py/.sql/.json file (got '{}').",
                path.display()
            ));
        }
    } else if !meta.is_dir() {
        return Err(format!("Refused non-directory/non-file repository path '{}'.", path.display()));
    }
    Ok(())
}

/// Validates a raw DAX parameter expression fragment (e.g., `{"APAC","EMEA"}` or `DATE(2026,1,1)`)
/// so it cannot inject comments, unclosed quotes/delimiters, multi-statement batches, XMLA tags,
/// or forbidden write/DDL keywords.
pub fn validate_raw_dax_param_expr(expr: &str) -> Result<(), String> {
    if expr.chars().any(|c| c == '\0' || (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))) {
        return Err("Raw DAX parameter expression contains illegal control characters.".to_string());
    }
    let chars: Vec<char> = expr.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut paren_depth: i32 = 0;
    let mut brace_depth: i32 = 0;

    while i < len {
        let c = chars[i];
        // Reject comments outside literals (prevents `--` / `/*` predicate-bypass smuggling)
        if i + 1 < len
            && ((c == '-' && chars[i + 1] == '-')
                || (c == '/' && chars[i + 1] == '/')
                || (c == '/' && chars[i + 1] == '*')
                || (c == '*' && chars[i + 1] == '/'))
        {
            return Err("Comments are not permitted inside raw DAX parameter expressions.".to_string());
        }
        if c == '"' {
            i += 1;
            let mut closed = false;
            while i < len {
                if chars[i] == '"' {
                    if i + 1 < len && chars[i + 1] == '"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unclosed double-quoted string inside raw DAX parameter expression.".to_string());
            }
            continue;
        }
        if c == '\'' {
            i += 1;
            let mut closed = false;
            while i < len {
                if chars[i] == '\'' {
                    if i + 1 < len && chars[i + 1] == '\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unclosed single-quoted table name inside raw DAX parameter expression.".to_string());
            }
            continue;
        }
        if c == '[' {
            i += 1;
            let mut closed = false;
            while i < len {
                if chars[i] == ']' {
                    if i + 1 < len && chars[i + 1] == ']' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unclosed '[' identifier inside raw DAX parameter expression.".to_string());
            }
            continue;
        }
        match c {
            '(' => paren_depth += 1,
            ')' => {
                paren_depth -= 1;
                if paren_depth < 0 {
                    return Err("Unbalanced ')' inside raw DAX parameter expression.".to_string());
                }
            }
            '{' => brace_depth += 1,
            '}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return Err("Unbalanced '}' inside raw DAX parameter expression.".to_string());
                }
            }
            _ => {}
        }
        i += 1;
    }
    if paren_depth != 0 {
        return Err("Unclosed '(' inside raw DAX parameter expression.".to_string());
    }
    if brace_depth != 0 {
        return Err("Unclosed '{' inside raw DAX parameter expression.".to_string());
    }

    let cleaned = strip_dax_comments_and_literals(expr);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("Raw DAX parameter expression cannot be empty.".to_string());
    }
    if trimmed.contains(';') {
        return Err("Raw DAX parameter expression cannot contain ';'.".to_string());
    }
    if trimmed.starts_with('<') {
        return Err("Raw DAX parameter expression cannot start with XMLA '<'.".to_string());
    }
    const FORBIDDEN_VERBS: &[&str] = &[
        "DROP", "CREATE", "ALTER", "DELETE", "UPDATE", "INSERT", "MERGE", "REFRESH",
        "CLEAR", "BACKUP", "RESTORE", "CALL", "EXEC", "EXECUTE", "GRANT", "REVOKE",
        "DRILLTHROUGH", "ATTACH", "DETACH",
    ];
    for tok in trimmed
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '$')
        .filter(|s| !s.is_empty())
    {
        let upper = tok.to_ascii_uppercase();
        if FORBIDDEN_VERBS.contains(&upper.as_str()) {
            return Err(format!(
                "Blocked forbidden keyword '{}' inside raw DAX parameter expression.",
                upper
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_microsoft_https_xmla_hosts_on_port_443() {
        assert!(validate_microsoft_https_url(
            "https://wabi-australia-southeast-b-primary-redirect.analysis.windows.net/xmla"
        )
        .is_ok());
        assert!(validate_microsoft_https_url("https://api.powerbi.com/v1.0/myorg/groups").is_ok());
        assert!(validate_microsoft_https_url(
            "https://southeastasia.asazure.windows.net/webapi/xmla"
        )
        .is_ok());

        // Reject SSRF / exfiltration / non-443 / IPv6
        assert!(validate_microsoft_https_url("http://api.powerbi.com/v1.0/myorg").is_err());
        assert!(validate_microsoft_https_url("https://api.powerbi.com:8443/v1.0/myorg").is_err());
        assert!(validate_microsoft_https_url("https://evil.example/xmla").is_err());
        assert!(validate_microsoft_https_url("https://api.powerbi.com.evil.com/xmla").is_err());
        assert!(validate_microsoft_https_url("https://169.254.169.254/latest").is_err());
        assert!(validate_microsoft_https_url("https://[::1]/xmla").is_err());
        assert!(validate_microsoft_https_url("https://user:pass@api.powerbi.com/xmla").is_err());
    }

    #[test]
    fn escapes_xml_injection_payloads() {
        let escaped = escape_xml("Sales]]></Statement><Delete><Object/></Delete>");
        assert!(!escaped.contains('<'));
        assert!(!escaped.contains('>'));
        assert!(escaped.contains("&lt;Delete&gt;"));
    }

    #[test]
    fn read_only_dax_guard_handles_utf8_and_blocks_bypass_tricks() {
        assert!(validate_read_only_dax("\u{FEFF}EVALUATE TOPN(10, 'Café Sales')").is_ok());
        assert!(validate_read_only_dax(
            "-- header\n/* block */\nDEFINE MEASURE 'Sales'[Net]]Val] = 1 EVALUATE { [Net]]Val] }"
        )
        .is_ok());
        assert!(validate_read_only_dax("SELECT * FROM $SYSTEM.TMSCHEMA_TABLES").is_ok());

        // Bypass attempts must be blocked
        assert!(validate_read_only_dax(r#"{"refresh":{"type":"full"}}"#).is_err());
        assert!(validate_read_only_dax("<ClearCache/>").is_err());
        assert!(validate_read_only_dax("EVALUATE {1}; DROP TABLE Sales").is_err());
        assert!(validate_read_only_dax("SELECT '$SYSTEM.FAKE' FROM Sales").is_err());
        assert!(validate_read_only_dax("DRILLTHROUGH SELECT * FROM $SYSTEM.TMSCHEMA_TABLES").is_err());
    }

    #[test]
    fn validates_guids_refresh_types_and_vpax_paths() {
        assert!(validate_guid("00000000-0000-4000-8000-000000000001", "workspace").is_ok());
        assert!(validate_guid("../../refreshes#foo", "dataset").is_err());
        assert_eq!(normalize_refresh_type("dataonly").unwrap(), "dataOnly");
        assert_eq!(normalize_refresh_type("CLEARVALUES").unwrap(), "clearValues");
        assert!(normalize_refresh_type("drop").is_err());
        assert!(validate_vpax_output_path(Path::new("/tmp/model.vpax")).is_ok());
        assert!(validate_vpax_output_path(Path::new("/tmp/model.sh")).is_err());
        assert!(validate_vpax_output_path(Path::new("/tmp/../etc/x.vpax")).is_err());
    }
}
