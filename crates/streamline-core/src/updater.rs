//! Cross-platform GitHub Releases update checker & one-click installer downloader
//! for Streamline Studio (macOS `.dmg` / Homebrew, Windows `.exe`/`.msi`, Linux `.AppImage`/`.deb`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;
use url::{Host, Url};

const REPO_SLUG: &str = "Streamline-Analytics/streamline-studio";
const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Streamline-Analytics/streamline-studio/releases/latest";
const MAX_INSTALLER_BYTES: usize = 250 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub release_notes: String,
    pub published_at: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub brew_command: Option<String>,
    pub platform_label: String,
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

pub fn validate_github_release_url(raw: &str) -> Result<Url, String> {
    let parsed = Url::parse(raw.trim()).map_err(|e| format!("Invalid update URL: {}", e))?;
    if parsed.scheme() != "https" {
        return Err("Refused non-HTTPS update URL.".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Refused update URL with embedded credentials.".to_string());
    }
    let host = match parsed.host() {
        Some(Host::Domain(d)) => d.to_ascii_lowercase(),
        _ => return Err("Refused update URL without a trusted domain.".to_string()),
    };
    let ok = match host.as_str() {
        "github.com" => parsed
            .path()
            .to_ascii_lowercase()
            .starts_with(&format!("/{}/", REPO_SLUG.to_ascii_lowercase())),
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" => true,
        _ => false,
    };
    if !ok {
        return Err(format!(
            "Refused untrusted update host '{}'. Only official Streamline-Analytics GitHub release URLs are permitted.",
            host
        ));
    }
    Ok(parsed)
}

pub fn sanitize_asset_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 180
        || trimmed.contains(['/', '\\', '\0'])
        || trimmed.contains("..")
    {
        return Err("Invalid installer asset filename.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let allowed_ext = lower.ends_with(".dmg")
        || lower.ends_with(".exe")
        || lower.ends_with(".msi")
        || lower.ends_with(".zip")
        || lower.ends_with(".appimage")
        || lower.ends_with(".deb")
        || lower.ends_with(".tar.gz");
    if !allowed_ext {
        return Err(format!("Unsupported installer file extension '{}'.", trimmed));
    }
    Ok(trimmed.to_string())
}

fn is_portable_mode() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("portable.txt").exists()))
        .unwrap_or(false)
}

fn select_platform_asset(assets: &[Value]) -> (Option<String>, Option<String>) {
    select_platform_asset_for(
        assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
        is_portable_mode(),
    )
}

fn select_platform_asset_for(
    assets: &[Value],
    os: &str,
    arch: &str,
    portable: bool,
) -> (Option<String>, Option<String>) {
    let candidates: Vec<(String, String)> = assets
        .iter()
        .filter_map(|a| {
            let name = a.get("name")?.as_str()?.trim().to_string();
            let url = a.get("browser_download_url")?.as_str()?.trim().to_string();
            if name.is_empty() || url.is_empty() {
                None
            } else {
                Some((name, url))
            }
        })
        .collect();

    let is_arm = arch == "aarch64" || arch == "arm64";
    let arch_hits: &[&str] = if is_arm {
        &["aarch64", "arm64"]
    } else {
        &["x64", "x86_64", "amd64", "intel"]
    };
    let matches_arch = |lower: &str| arch_hits.iter().any(|k| lower.contains(k));

    let pick = match os {
        "macos" => candidates
            .iter()
            .find(|(n, _)| {
                let l = n.to_ascii_lowercase();
                l.ends_with(".dmg") && (l.contains("universal") || matches_arch(&l))
            })
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(n, _)| n.to_ascii_lowercase().ends_with(".dmg"))
            }),
        "windows" => {
            if portable {
                candidates
                    .iter()
                    .find(|(n, _)| {
                        let l = n.to_ascii_lowercase();
                        l.ends_with(".zip") && l.contains("portable") && matches_arch(&l)
                    })
                    .or_else(|| {
                        candidates.iter().find(|(n, _)| {
                            let l = n.to_ascii_lowercase();
                            l.ends_with(".zip") && l.contains("portable")
                        })
                    })
            } else {
                candidates
                    .iter()
                    .find(|(n, _)| {
                        let l = n.to_ascii_lowercase();
                        l.ends_with("-setup.exe") && matches_arch(&l)
                    })
                    .or_else(|| {
                        candidates.iter().find(|(n, _)| {
                            let l = n.to_ascii_lowercase();
                            l.ends_with(".msi") && matches_arch(&l)
                        })
                    })
                    .or_else(|| {
                        candidates.iter().find(|(n, _)| {
                            let l = n.to_ascii_lowercase();
                            l.ends_with(".exe") && matches_arch(&l)
                        })
                    })
                    .or_else(|| {
                        candidates
                            .iter()
                            .find(|(n, _)| n.to_ascii_lowercase().ends_with("-setup.exe"))
                    })
            }
        }
        _ => candidates
            .iter()
            .find(|(n, _)| {
                let l = n.to_ascii_lowercase();
                l.ends_with(".appimage") && matches_arch(&l)
            })
            .or_else(|| {
                candidates.iter().find(|(n, _)| {
                    let l = n.to_ascii_lowercase();
                    l.ends_with(".deb") && matches_arch(&l)
                })
            })
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(n, _)| n.to_ascii_lowercase().ends_with(".appimage"))
            })
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(n, _)| n.to_ascii_lowercase().ends_with(".deb"))
            }),
    };

    match pick {
        Some((n, u)) => (Some(n.clone()), Some(u.clone())),
        None => (None, None),
    }
}

/// Query GitHub Releases for the latest Streamline Studio version and platform installer.
pub async fn check_for_update(current_version: &str) -> Result<AppUpdateInfo, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| format!("Update HTTP client error: {}", e))?;

    let resp = client
        .get(LATEST_RELEASE_API)
        .header("User-Agent", format!("StreamlineStudio/{}", current_version))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Could not check GitHub Releases: {}", e))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(format!("GitHub Releases returned HTTP {}.", status.as_u16()));
    }

    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GitHub Releases JSON: {}", e))?;

    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let latest_version = tag.trim_start_matches(['v', 'V']).to_string();
    let release_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/Streamline-Analytics/streamline-studio/releases/latest")
        .to_string();
    let release_notes = val
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let published_at = val
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let assets = val
        .get("assets")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);

    let (asset_name, asset_url) = select_platform_asset(assets);
    let update_available = is_newer_version(current_version, &latest_version);

    let brew_command = if cfg!(target_os = "macos") {
        Some("brew upgrade --cask streamline-studio && brew upgrade streamline".to_string())
    } else {
        None
    };

    let platform_label = format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH);

    Ok(AppUpdateInfo {
        current_version: current_version.trim_start_matches(['v', 'V']).to_string(),
        latest_version,
        update_available,
        release_url,
        release_notes,
        published_at,
        asset_name,
        asset_url,
        brew_command,
        platform_label,
    })
}

/// Validate that an initial caller-supplied installer URL belongs strictly to our official
/// GitHub Releases download path (preventing cross-repo downloads from shared `objects.githubusercontent.com`).
pub fn validate_official_release_download_url(raw: &str) -> Result<Url, String> {
    let parsed = validate_github_release_url(raw)?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let expected_prefix = format!("/{}/releases/download/", REPO_SLUG.to_ascii_lowercase());
    if host != "github.com" || !parsed.path().to_ascii_lowercase().starts_with(&expected_prefix) {
        return Err(
            "Refused installer URL: initial download URL must be an official Streamline-Analytics GitHub release asset."
                .to_string(),
        );
    }
    Ok(parsed)
}

/// Download a verified GitHub Release installer into Downloads and open it natively.
pub async fn download_and_open_installer(
    asset_url: &str,
    asset_name: &str,
) -> Result<String, String> {
    validate_official_release_download_url(asset_url)?;
    let safe_name = sanitize_asset_name(asset_name)?;

    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects downloading update.");
        }
        match validate_github_release_url(attempt.url().as_str()) {
            Ok(_) => attempt.follow(),
            Err(e) => attempt.error(e),
        }
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .redirect(policy)
        .build()
        .map_err(|e| format!("Download HTTP client error: {}", e))?;

    let mut resp = client
        .get(asset_url)
        .header("User-Agent", "StreamlineStudio-Updater/1.0")
        .send()
        .await
        .map_err(|e| format!("Failed downloading installer: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Installer download failed with HTTP {}.",
            resp.status().as_u16()
        ));
    }

    if let Some(cl) = resp.content_length() {
        if cl as usize > MAX_INSTALLER_BYTES {
            return Err("Refused installer exceeding 250 MB safety limit.".to_string());
        }
    }

    let target_dir: PathBuf = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
    if let Ok(meta) = std::fs::symlink_metadata(&target_dir) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to write installer into symlinked downloads directory.".to_string());
        }
    }
    let dest_path = target_dir.join(&safe_name);
    if let Ok(meta) = std::fs::symlink_metadata(&dest_path) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to overwrite symlinked installer path.".to_string());
        }
    }
    let mut file = std::fs::File::create(&dest_path)
        .map_err(|e| format!("Could not create '{}': {}", dest_path.display(), e))?;

    let mut written: usize = 0;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download stream interrupted: {}", e))?
    {
        written = written.saturating_add(chunk.len());
        if written > MAX_INSTALLER_BYTES {
            drop(file);
            let _ = std::fs::remove_file(&dest_path);
            return Err("Download aborted: exceeded 250 MB safety limit.".to_string());
        }
        file.write_all(&chunk)
            .map_err(|e| format!("Failed writing installer file: {}", e))?;
    }
    file.flush()
        .map_err(|e| format!("Failed flushing installer file: {}", e))?;
    drop(file);

    open_local_installer(&dest_path)?;
    Ok(dest_path.to_string_lossy().into_owned())
}

fn open_local_installer(path: &PathBuf) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed opening installer: {}", e))?;
        return Ok(());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed launching installer: {}", e))?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Failed opening installer: {}", e))?;
        Ok(())
    }
}

/// Open a verified Streamline Studio GitHub release page in the default browser.
pub fn open_release_page(url: &str) -> Result<(), String> {
    validate_github_release_url(url)?;
    crate::platform::open_https_url(url, Some("github.com"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_version("0.6.5", "0.6.6"));
        assert!(is_newer_version("0.6.5", "v0.7.0"));
        assert!(is_newer_version("0.6.5", "1.0.0"));
        assert!(!is_newer_version("0.6.5", "0.6.5"));
        assert!(!is_newer_version("0.6.6", "0.6.5"));
    }

    #[test]
    fn validates_only_official_github_release_urls() {
        assert!(validate_github_release_url(
            "https://github.com/Streamline-Analytics/streamline-studio/releases/tag/v0.6.6"
        )
        .is_ok());
        assert!(validate_github_release_url(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/test.dmg"
        )
        .is_ok());
        assert!(validate_github_release_url("http://github.com/Streamline-Analytics/streamline-studio/releases").is_err());
        assert!(validate_github_release_url("https://github.com/evil-org/malware/releases").is_err());
        assert!(validate_github_release_url("https://evil.example/update.dmg").is_err());
    }

    #[test]
    fn sanitizes_installer_asset_names() {
        assert!(sanitize_asset_name("Streamline_Studio_0.6.6_universal.dmg").is_ok());
        assert!(sanitize_asset_name("Streamline_Studio_0.6.6_x64-setup.exe").is_ok());
        assert!(sanitize_asset_name("Streamline-Studio-windows-arm64-portable.zip").is_ok());
        assert!(sanitize_asset_name("../evil.dmg").is_err());
        assert!(sanitize_asset_name("payload.sh").is_err());
    }

    #[test]
    fn selects_exact_platform_arch_and_portable_assets() {
        let assets = vec![
            serde_json::json!({"name": "Streamline.Studio_0.6.6_universal.dmg", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/Streamline.Studio_0.6.6_universal.dmg"}),
            serde_json::json!({"name": "Streamline.Studio_0.6.6_x64-setup.exe", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/Streamline.Studio_0.6.6_x64-setup.exe"}),
            serde_json::json!({"name": "Streamline.Studio_0.6.6_arm64-setup.exe", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/Streamline.Studio_0.6.6_arm64-setup.exe"}),
            serde_json::json!({"name": "Streamline-Studio-windows-x64-portable.zip", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/Streamline-Studio-windows-x64-portable.zip"}),
            serde_json::json!({"name": "Streamline-Studio-windows-arm64-portable.zip", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/Streamline-Studio-windows-arm64-portable.zip"}),
            serde_json::json!({"name": "streamline-studio_0.6.6_amd64.AppImage", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/streamline-studio_0.6.6_amd64.AppImage"}),
            serde_json::json!({"name": "streamline-studio_0.6.6_aarch64.AppImage", "browser_download_url": "https://github.com/Streamline-Analytics/streamline-studio/releases/download/v0.6.6/streamline-studio_0.6.6_aarch64.AppImage"}),
        ];

        assert_eq!(select_platform_asset_for(&assets, "macos", "aarch64", false).0.as_deref(), Some("Streamline.Studio_0.6.6_universal.dmg"));
        assert_eq!(select_platform_asset_for(&assets, "windows", "x86_64", false).0.as_deref(), Some("Streamline.Studio_0.6.6_x64-setup.exe"));
        assert_eq!(select_platform_asset_for(&assets, "windows", "aarch64", false).0.as_deref(), Some("Streamline.Studio_0.6.6_arm64-setup.exe"));
        assert_eq!(select_platform_asset_for(&assets, "windows", "x86_64", true).0.as_deref(), Some("Streamline-Studio-windows-x64-portable.zip"));
        assert_eq!(select_platform_asset_for(&assets, "windows", "aarch64", true).0.as_deref(), Some("Streamline-Studio-windows-arm64-portable.zip"));
        assert_eq!(select_platform_asset_for(&assets, "linux", "x86_64", false).0.as_deref(), Some("streamline-studio_0.6.6_amd64.AppImage"));
        assert_eq!(select_platform_asset_for(&assets, "linux", "aarch64", false).0.as_deref(), Some("streamline-studio_0.6.6_aarch64.AppImage"));
    }
}
