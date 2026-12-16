//! Cross-platform OS helpers for launching verified HTTPS SSO URLs in the system browser
//! and locating/invoking external cloud CLIs (`az`, `aws`, `gcloud`, `databricks`) across
//! Windows (`.cmd`/`.exe` + default MSI install paths), macOS (Homebrew/GUI PATH), and Linux.

use std::process::{Command, Output};

/// Validate an HTTPS URL (optionally pinned to an exact host) and open it in the OS default browser.
///
/// On Windows, uses `rundll32 url.dll,FileProtocolHandler <url>` instead of `cmd /C start` so
/// `&` query parameters in OAuth2/PKCE sign-in URLs are never split or interpreted by `cmd.exe`.
pub fn open_https_url(url: &str, required_host: Option<&str>) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|_| "Invalid SSO URL".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Refusing to open non-HTTPS sign-in URL.".to_string());
    }
    if let Some(expected_host) = required_host {
        if parsed.host_str() != Some(expected_host) {
            return Err(format!(
                "Refusing to open sign-in URL for unexpected host (expected {}).",
                expected_host
            ));
        }
    }
    let safe_url = parsed.as_str();
    if safe_url.chars().any(|c| c.is_control()) {
        return Err("Refusing to open URL containing control characters.".to_string());
    }

    #[cfg(target_os = "macos")]
    let status = Command::new("open").arg(safe_url).spawn();

    #[cfg(target_os = "windows")]
    let status = Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", safe_url])
        .spawn();

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let status = Command::new("xdg-open").arg(safe_url).spawn();

    status
        .map(|_| ())
        .map_err(|e| format!("Failed opening system browser for sign-in: {}", e))
}

/// Return ordered executable candidates for a cloud CLI (`az`, `gcloud`, `aws`, `databricks`)
/// appropriate for the current OS, including standard Windows `.cmd`/`.exe` MSI locations and
/// macOS Homebrew paths.
pub fn cli_candidates(name: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        let mut out: Vec<String> = match name {
            "az" => vec![
                "az.cmd".into(),
                "az.exe".into(),
                "az".into(),
                r"C:\Program Files\Microsoft SDKs\Azure\CLI2\wbin\az.cmd".into(),
                r"C:\Program Files (x86)\Microsoft SDKs\Azure\CLI2\wbin\az.cmd".into(),
            ],
            "gcloud" => {
                let mut v = vec!["gcloud.cmd".into(), "gcloud.exe".into(), "gcloud".into()];
                if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
                    if !local_app.trim().is_empty() {
                        v.push(format!(
                            r"{}\Google\Cloud SDK\google-cloud-sdk\bin\gcloud.cmd",
                            local_app.trim_end_matches('\\')
                        ));
                    }
                }
                v.push(r"C:\Program Files (x86)\Google\Cloud SDK\google-cloud-sdk\bin\gcloud.cmd".into());
                v.push(r"C:\Program Files\Google\Cloud SDK\google-cloud-sdk\bin\gcloud.cmd".into());
                v
            }
            "aws" => vec![
                "aws.exe".into(),
                "aws.cmd".into(),
                "aws".into(),
                r"C:\Program Files\Amazon\AWSCLIV2\aws.exe".into(),
            ],
            other => vec![format!("{}.exe", other), format!("{}.cmd", other), other.into()],
        };
        // Deduplicate while preserving priority order
        let mut seen = std::collections::HashSet::new();
        out.retain(|c| seen.insert(c.to_ascii_lowercase()));
        out
    }

    #[cfg(not(target_os = "windows"))]
    {
        vec![
            name.to_string(),
            format!("/opt/homebrew/bin/{}", name),
            format!("/usr/local/bin/{}", name),
            format!("/usr/bin/{}", name),
        ]
    }
}

/// Spawn a CLI command and collect its output, suppressing console window flashes on Windows GUI builds.
pub fn run_cli_output(bin: &str, args: &[&str]) -> std::io::Result<Output> {
    let mut cmd = Command::new(bin);
    cmd.args(args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_launcher_rejects_non_https_and_wrong_host() {
        assert!(open_https_url("file:///etc/passwd", None).is_err());
        assert!(open_https_url("http://login.microsoftonline.com/test", None).is_err());
        assert!(open_https_url("https://evil.example/login", Some("login.microsoftonline.com")).is_err());
        assert!(open_https_url("not a url", None).is_err());
    }

    #[test]
    fn cli_candidates_returns_non_empty_ordered_paths() {
        let az = cli_candidates("az");
        assert!(!az.is_empty());
        assert!(az.iter().any(|c| c.contains("az")));
        let gcloud = cli_candidates("gcloud");
        assert!(!gcloud.is_empty());
        assert!(gcloud.iter().any(|c| c.contains("gcloud")));
    }
}
