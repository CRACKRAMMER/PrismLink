use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_GITHUB_REPOSITORY: &str = "CRACKRAMMER/PrismLink";
const GITHUB_API_BASE: &str = "https://api.github.com";
const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_SHA_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateAsset {
    pub name: String,
    pub download_url: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdateCheckResult {
    pub current_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    pub has_update: bool,
    /// `update_available` | `up_to_date` | `no_published_release` | `error`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_asset: Option<AppUpdateAsset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_hint: Option<String>,
    #[serde(default)]
    pub assets: Vec<AppUpdateAsset>,
    pub platform: String,
    pub mode: String,
    pub checked_at: String,
}

#[derive(Debug, Deserialize)]
struct GhReleasePayload {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    assets: Vec<GhAssetPayload>,
}

#[derive(Debug, Deserialize)]
struct GhAssetPayload {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: String,
}

fn parse_semver(raw: &str) -> ParsedSemver {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or_else(|| raw.trim());
    let no_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match no_build.split_once('-') {
        Some((c, p)) => (c, p.to_owned()),
        None => (no_build, String::new()),
    };
    let mut nums = core.split('.').map(|part| part.parse::<u64>().unwrap_or(0));
    ParsedSemver {
        major: nums.next().unwrap_or(0),
        minor: nums.next().unwrap_or(0),
        patch: nums.next().unwrap_or(0),
        pre,
    }
}

/// Compare two SemVer version strings (`v0.1.3` vs `0.1.4`, including `-rc.1` prereleases).
pub fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let pa = parse_semver(a);
    let pb = parse_semver(b);
    let core_cmp = (pa.major, pa.minor, pa.patch).cmp(&(pb.major, pb.minor, pb.patch));
    if core_cmp != Ordering::Equal {
        return core_cmp;
    }
    if pa.pre == pb.pre {
        return Ordering::Equal;
    }
    if pa.pre.is_empty() {
        return Ordering::Greater;
    }
    if pb.pre.is_empty() {
        return Ordering::Less;
    }
    let a_parts: Vec<&str> = pa.pre.split('.').collect();
    let b_parts: Vec<&str> = pb.pre.split('.').collect();
    let max_len = a_parts.len().max(b_parts.len());
    for i in 0..max_len {
        match (a_parts.get(i), b_parts.get(i)) {
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ap), Some(bp)) => match (ap.parse::<u64>(), bp.parse::<u64>()) {
                (Ok(ai), Ok(bi)) => {
                    let ord = ai.cmp(&bi);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                _ => {
                    let ord = ap.cmp(bp);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
            },
            (None, None) => break,
        }
    }
    Ordering::Equal
}

/// Parse a standard `SHA256SUMS.txt` file into `filename -> lowercase 64-hex sha256`.
pub fn parse_sha256_sums(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in body.lines() {
        let mut fields = line.split_whitespace();
        let Some(raw_digest) = fields.next() else {
            continue;
        };
        let Some(raw_name) = fields.next() else {
            continue;
        };
        let digest = raw_digest.trim().to_ascii_lowercase();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let cleaned = raw_name.trim().trim_start_matches('*').replace('\\', "/");
        let basename = cleaned.rsplit('/').next().unwrap_or("").trim();
        if !basename.is_empty() && basename != "." {
            out.insert(basename.to_owned(), digest);
        }
    }
    out
}

pub fn is_arch_linux_host() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::path::Path::new("/etc/arch-release").exists()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Choose the most appropriate release artifact & optional package-manager upgrade command
/// for `(os, arch, mode, is_arch_linux)`.
pub fn pick_recommended_asset(
    assets: &[AppUpdateAsset],
    os: &str,
    arch: &str,
    mode: &str,
    is_arch_linux: bool,
) -> (Option<AppUpdateAsset>, Option<String>) {
    let find_first = |predicates: &[&dyn Fn(&str) -> bool]| -> Option<AppUpdateAsset> {
        for pred in predicates {
            if let Some(asset) = assets.iter().find(|a| pred(&a.name.to_ascii_lowercase())) {
                return Some(asset.clone());
            }
        }
        None
    };

    if mode == "android" || os == "android" {
        let asset = find_first(&[&|n| n.ends_with(".apk") && n.contains("arm64"), &|n| {
            n.ends_with(".apk")
        }]);
        return (asset, None);
    }

    match os {
        "windows" => {
            let asset = find_first(&[&|n| n.ends_with(".msi"), &|n| n.ends_with(".exe"), &|n| {
                n.contains("windows") && n.ends_with(".zip")
            }]);
            (asset, None)
        }
        "macos" | "darwin" => {
            let asset = find_first(&[
                &|n| n.ends_with(".dmg") && (arch != "aarch64" || n.contains("arm64")),
                &|n| n.ends_with(".dmg"),
            ]);
            (asset, Some("brew upgrade --cask prismlink".to_owned()))
        }
        "linux" => {
            if is_arch_linux {
                let asset = find_first(&[
                    &|n| {
                        n.starts_with("prismlink-")
                            && !n.starts_with("prismlink-relay-")
                            && n.ends_with(".pkg.tar.zst")
                    },
                    &|n| n.ends_with(".appimage"),
                ]);
                return (asset, Some("sudo pacman -Syu prismlink".to_owned()));
            }
            let asset = find_first(&[
                &|n| n.ends_with(".appimage"),
                &|n| n.ends_with(".deb"),
                &|n| n.ends_with(".rpm"),
                &|n| n.contains("linux") && !n.contains("relay") && n.ends_with(".tar.gz"),
            ]);
            (asset, None)
        }
        _ => (None, None),
    }
}

fn checked_at_iso_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_rfc3339(secs)
}

fn format_unix_rfc3339(unix_secs: u64) -> String {
    // Civil date from Unix days (Howard Hinnant's algorithm, zero chrono dependency)
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

async fn fetch_limited_text(
    client: &reqwest::Client,
    url: &str,
    accept: &str,
    max_bytes: usize,
) -> Result<(reqwest::StatusCode, String), String> {
    let resp = client
        .get(url)
        .header("Accept", accept)
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let status = resp.status();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("response read error: {e}"))?;
    let slice = &bytes[..bytes.len().min(max_bytes)];
    Ok((status, String::from_utf8_lossy(slice).into_owned()))
}

async fn fetch_latest_release(
    client: &reqwest::Client,
    repo: &str,
    include_prerelease: bool,
) -> Result<Option<GhReleasePayload>, String> {
    if !include_prerelease {
        let url = format!("{GITHUB_API_BASE}/repos/{repo}/releases/latest");
        let (status, body) =
            fetch_limited_text(client, &url, "application/vnd.github+json", MAX_JSON_BYTES).await?;
        if status == reqwest::StatusCode::OK {
            let rel: GhReleasePayload =
                serde_json::from_str(&body).map_err(|e| format!("invalid release JSON: {e}"))?;
            return Ok(Some(rel));
        }
        if status != reqwest::StatusCode::NOT_FOUND {
            return Err(format!(
                "GitHub Releases API returned HTTP {}",
                status.as_u16()
            ));
        }
    }

    let url = format!("{GITHUB_API_BASE}/repos/{repo}/releases?per_page=8");
    let (status, body) =
        fetch_limited_text(client, &url, "application/vnd.github+json", MAX_JSON_BYTES).await?;
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if status != reqwest::StatusCode::OK {
        return Err(format!(
            "GitHub Releases API returned HTTP {}",
            status.as_u16()
        ));
    }
    let list: Vec<GhReleasePayload> =
        serde_json::from_str(&body).map_err(|e| format!("invalid releases list JSON: {e}"))?;
    Ok(list.into_iter().find(|r| !r.draft))
}

/// Check GitHub Releases for a newer PrismLink version and select the best installer asset.
pub async fn check_github_app_update(
    current_version: &str,
    mode: &str,
    include_prerelease: bool,
) -> AppUpdateCheckResult {
    let clean_current = current_version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    let platform = format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH);
    let mut result = AppUpdateCheckResult {
        current_version: clean_current.clone(),
        latest_version: None,
        has_update: false,
        status: "error".to_owned(),
        message: None,
        prerelease: false,
        release_name: None,
        release_notes: None,
        published_at: None,
        release_url: None,
        recommended_asset: None,
        install_hint: None,
        assets: Vec::new(),
        platform,
        mode: mode.to_owned(),
        checked_at: checked_at_iso_utc(),
    };

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent(format!("PrismLink/{clean_current}"))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            result.message = Some(format!("HTTP client init failed: {e}"));
            return result;
        }
    };

    let rel =
        match fetch_latest_release(&client, DEFAULT_GITHUB_REPOSITORY, include_prerelease).await {
            Ok(Some(rel)) => rel,
            Ok(None) => {
                result.status = "no_published_release".to_owned();
                result.release_url = Some(format!(
                    "https://github.com/{DEFAULT_GITHUB_REPOSITORY}/releases"
                ));
                result.message = Some("No published release found yet.".to_owned());
                return result;
            }
            Err(err) => {
                result.status = "error".to_owned();
                result.message = Some(err);
                return result;
            }
        };

    let latest = rel
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    let mut sha_by_name = HashMap::new();
    for asset in &rel.assets {
        let low = asset.name.trim().to_ascii_lowercase();
        if (low == "sha256sums.txt" || low == "checksums.txt" || low.ends_with(".sha256"))
            && asset.browser_download_url.starts_with("https://")
            && let Ok((status, body)) = fetch_limited_text(
                &client,
                &asset.browser_download_url,
                "text/plain",
                MAX_SHA_BYTES,
            )
            .await
            && status == reqwest::StatusCode::OK
        {
            sha_by_name.extend(parse_sha256_sums(&body));
        }
    }

    let assets: Vec<AppUpdateAsset> = rel
        .assets
        .into_iter()
        .filter(|a| !a.name.trim().is_empty() && a.browser_download_url.starts_with("https://"))
        .map(|a| {
            let sha256 = sha_by_name.get(&a.name).cloned();
            AppUpdateAsset {
                name: a.name,
                download_url: a.browser_download_url,
                size: a.size,
                sha256,
            }
        })
        .collect();

    let (recommended_asset, install_hint) = pick_recommended_asset(
        &assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
        mode,
        is_arch_linux_host(),
    );

    let has_update = compare_semver(&clean_current, &latest) == std::cmp::Ordering::Less;
    result.latest_version = Some(latest);
    result.has_update = has_update;
    result.status = if has_update {
        "update_available".to_owned()
    } else {
        "up_to_date".to_owned()
    };
    result.prerelease = rel.prerelease;
    result.release_name = Some(if rel.name.trim().is_empty() {
        rel.tag_name.clone()
    } else {
        rel.name
    });
    result.release_notes = Some(rel.body.trim().to_owned());
    result.published_at = if rel.published_at.is_empty() {
        None
    } else {
        Some(rel.published_at)
    };
    result.release_url = Some(if rel.html_url.starts_with("https://") {
        rel.html_url
    } else {
        format!(
            "https://github.com/{DEFAULT_GITHUB_REPOSITORY}/releases/tag/{}",
            rel.tag_name
        )
    });
    result.recommended_asset = recommended_asset;
    result.install_hint = install_hint;
    result.assets = assets;
    result
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::*;

    #[test]
    fn compare_semver_orders_releases_and_prereleases_accurately() {
        assert_eq!(compare_semver("0.1.3", "0.1.4"), Ordering::Less);
        assert_eq!(compare_semver("v0.1.4", "0.1.4"), Ordering::Equal);
        assert_eq!(compare_semver("0.2.0", "0.1.9"), Ordering::Greater);
        assert_eq!(compare_semver("0.1.4-rc.1", "0.1.4"), Ordering::Less);
        assert_eq!(compare_semver("0.1.4-rc.2", "0.1.4-rc.10"), Ordering::Less);
    }

    #[test]
    fn parse_sha256_sums_extracts_valid_64_hex_entries_only() {
        let raw = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  *dist/prismlink-macos-arm64.dmg\n\
                   badhash  ignored.bin\n\
                   ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789  prismlink-windows-x64.msi\n";
        let map = parse_sha256_sums(raw);
        assert_eq!(map.len(), 2);
        assert_eq!(
            map.get("prismlink-macos-arm64.dmg").map(String::as_str),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            map.get("prismlink-windows-x64.msi").map(String::as_str),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );
    }

    #[test]
    fn pick_recommended_asset_matches_all_supported_platforms() {
        let mk = |name: &str| AppUpdateAsset {
            name: name.to_owned(),
            download_url: format!("https://example.com/{name}"),
            size: 1024,
            sha256: None,
        };
        let assets = vec![
            mk("prismlink-macos-arm64.dmg"),
            mk("prismlink-windows-x64.msi"),
            mk("prismlink-linux-x64.AppImage"),
            mk("prismlink-0.1.4-1-x86_64.pkg.tar.zst"),
            mk("prismlink-relay-0.1.4-1-x86_64.pkg.tar.zst"),
            mk("prismlink-android-arm64.apk"),
        ];

        let (mac, mac_hint) = pick_recommended_asset(&assets, "macos", "aarch64", "desktop", false);
        assert_eq!(mac.unwrap().name, "prismlink-macos-arm64.dmg");
        assert_eq!(mac_hint.as_deref(), Some("brew upgrade --cask prismlink"));

        let (arch, arch_hint) = pick_recommended_asset(&assets, "linux", "x86_64", "desktop", true);
        assert_eq!(arch.unwrap().name, "prismlink-0.1.4-1-x86_64.pkg.tar.zst");
        assert_eq!(arch_hint.as_deref(), Some("sudo pacman -Syu prismlink"));

        let (lin, _) = pick_recommended_asset(&assets, "linux", "x86_64", "desktop", false);
        assert_eq!(lin.unwrap().name, "prismlink-linux-x64.AppImage");

        let (win, _) = pick_recommended_asset(&assets, "windows", "x86_64", "desktop", false);
        assert_eq!(win.unwrap().name, "prismlink-windows-x64.msi");

        let (and, _) = pick_recommended_asset(&assets, "android", "aarch64", "android", false);
        assert_eq!(and.unwrap().name, "prismlink-android-arm64.apk");
    }
}
