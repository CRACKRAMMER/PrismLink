use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::Version;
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
    name: Option<String>,
    body: Option<String>,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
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

fn version_text(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed)
}

fn parse_semver(raw: &str) -> Option<Version> {
    Version::parse(version_text(raw)).ok()
}

/// Compare SemVer precedence, ignoring build metadata. Invalid tags sort below valid versions.
pub fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_semver(a), parse_semver(b)) {
        (Some(a), Some(b)) => a.cmp_precedence(&b),
        (a, b) => a.is_some().cmp(&b.is_some()),
    }
}

fn select_release(
    releases: impl IntoIterator<Item = GhReleasePayload>,
    include_prerelease: bool,
) -> Option<GhReleasePayload> {
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|mut release| {
            let version = parse_semver(&release.tag_name)?;
            // A preview tag can be published without GitHub's prerelease flag.
            release.prerelease |= !version.pre.is_empty();
            (include_prerelease || !release.prerelease).then_some((version, release))
        })
        .max_by(|(a, _), (b, _)| a.cmp_precedence(b))
        .map(|(_, release)| release)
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

fn canonical_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "arm64" | "aarch64" => Some("arm64"),
        "x64" | "amd64" | "x86_64" => Some("x64"),
        _ => None,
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
    let Some(arch) = canonical_arch(&arch.to_ascii_lowercase()) else {
        return (None, None);
    };
    let os = if mode == "android" { "android" } else { os };
    let extensions: &[&str] = match os {
        "android" => &[".apk"],
        "windows" => &[".msi", ".exe", ".zip"],
        "macos" | "darwin" => &[".dmg"],
        "linux" if is_arch_linux => &[".pkg.tar.zst", ".appimage"],
        "linux" => &[".appimage", ".deb", ".rpm", ".tar.gz"],
        _ => return (None, None),
    };

    let asset = assets
        .iter()
        .filter_map(|asset| {
            let name = asset.name.to_ascii_lowercase().replace("x86_64", "x64");
            let priority = extensions.iter().position(|ext| name.ends_with(ext))?;
            let parts: Vec<_> = name.split(['-', '_', '.']).collect();
            if parts.first() != Some(&"prismlink")
                || parts.contains(&"relay")
                || (name.ends_with(".zip") && !parts.contains(&"windows"))
                || (name.ends_with(".tar.gz") && !parts.contains(&"linux"))
            {
                return None;
            }
            let native = parts.iter().any(|part| canonical_arch(part) == Some(arch));
            let universal = matches!(os, "android" | "macos" | "darwin")
                && parts
                    .iter()
                    .any(|part| matches!(*part, "universal" | "universal2"));
            (native || universal).then_some(((priority, !native), asset))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, asset)| asset.clone());

    // The published cask and pacman repository currently support one architecture each.
    let hint = match (os, arch) {
        ("macos" | "darwin", "arm64") if asset.is_some() => Some("brew upgrade --cask prismlink"),
        ("linux", "x64") if is_arch_linux => Some("sudo pacman -Syu prismlink"),
        _ => None,
    };
    (asset, hint.map(str::to_owned))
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
    let mut resp = client
        .get(url)
        .header("Accept", accept)
        .send()
        .await
        .map_err(|e| format!("network error: {e}"))?;
    let status = resp.status();
    let mut buf = Vec::with_capacity(max_bytes.min(16 * 1024));
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("response read error: {e}"))?
    {
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if buf.len() >= max_bytes {
            break;
        }
    }
    Ok((status, String::from_utf8_lossy(&buf).into_owned()))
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
            if let Some(stable) = select_release([rel], false) {
                return Ok(Some(stable));
            }
        } else if status != reqwest::StatusCode::NOT_FOUND {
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
    Ok(select_release(list, include_prerelease))
}

/// Check GitHub Releases for a newer PrismLink version and select the best installer asset.
pub async fn check_github_app_update(
    current_version: &str,
    mode: &str,
    include_prerelease: bool,
) -> AppUpdateCheckResult {
    let clean_current = version_text(current_version).to_owned();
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

    if Version::parse(&clean_current).is_err() {
        result.message = Some("Invalid current application version.".to_owned());
        return result;
    }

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

    let latest = version_text(&rel.tag_name).to_owned();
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
    result.release_name = Some(
        rel.name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| rel.tag_name.clone()),
    );
    result.release_notes = rel.body.map(|body| body.trim().to_owned());
    result.published_at = rel.published_at.filter(|date| !date.trim().is_empty());
    result.release_url = Some(
        rel.html_url
            .filter(|url| url.starts_with("https://"))
            .unwrap_or_else(|| {
                format!(
                    "https://github.com/{DEFAULT_GITHUB_REPOSITORY}/releases/tag/{}",
                    rel.tag_name
                )
            }),
    );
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
    fn semver_respects_numeric_identifiers_and_ignores_build_metadata() {
        assert_eq!(
            compare_semver("V1.0.0+build.7", "1.0.0+build.9"),
            Ordering::Equal
        );
        assert_eq!(compare_semver("1.0.0-9", "1.0.0-1a"), Ordering::Less);
        assert_eq!(
            compare_semver(
                "1.0.0-rc.99999999999999999999",
                "1.0.0-rc.100000000000000000000"
            ),
            Ordering::Less,
        );
    }

    #[test]
    fn stable_fallback_excludes_all_previews_drafts_and_invalid_tags() {
        let releases: Vec<GhReleasePayload> = serde_json::from_str(
            r#"[
            {"tag_name":"v9.0.0","draft":true,"published_at":null},
            {"tag_name":"v8.0.0","prerelease":true,"name":null},
            {"tag_name":"v7.0.0-preview.1","prerelease":false,"body":null},
            {"tag_name":"nightly"},
            {"tag_name":"v6.0.0-01"}
        ]"#,
        )
        .unwrap();
        assert!(select_release(releases, false).is_none());
    }

    #[test]
    fn list_selection_uses_the_highest_eligible_semver_even_with_nullable_metadata() {
        let releases = || {
            serde_json::from_str::<Vec<GhReleasePayload>>(
                r#"[
            {"tag_name":"v3.0.0","draft":true},
            {"tag_name":"v2.0.0-rc.2","prerelease":true},
            {"tag_name":"v1.2.0"},
            {"tag_name":"v2.0.0-rc.10"},
            {"tag_name":"v1.10.0","name":null,"body":null,"published_at":null}
        ]"#,
            )
            .unwrap()
        };
        let stable = select_release(releases(), false).unwrap();
        assert_eq!(stable.tag_name, "v1.10.0");
        assert!(!stable.prerelease);
        assert!(stable.name.is_none() && stable.body.is_none() && stable.published_at.is_none());
        let preview = select_release(releases(), true).unwrap();
        assert_eq!(preview.tag_name, "v2.0.0-rc.10");
        assert!(preview.prerelease);
    }

    #[test]
    fn preview_opt_in_still_includes_stable_and_respects_github_flags() {
        let releases: Vec<GhReleasePayload> = serde_json::from_str(
            r#"[
            {"tag_name":"v2.0.0-beta.1","prerelease":true},
            {"tag_name":"v2.0.0"}
        ]"#,
        )
        .unwrap();
        assert_eq!(select_release(releases, true).unwrap().tag_name, "v2.0.0");
        let marked: GhReleasePayload =
            serde_json::from_str(r#"{"tag_name":"v2.0.0","prerelease":true}"#).unwrap();
        assert!(select_release([marked], true).unwrap().prerelease);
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

    fn mk(name: &str) -> AppUpdateAsset {
        AppUpdateAsset {
            name: name.to_owned(),
            download_url: format!("https://example.com/{name}"),
            size: 1024,
            sha256: None,
        }
    }

    #[test]
    fn incompatible_architectures_and_relay_packages_are_not_recommended() {
        let assets = [
            mk("prismlink-macos-arm64.dmg"),
            mk("prismlink-windows-x64.msi"),
            mk("prismlink-linux-x64.AppImage"),
            mk("prismlink-relay-linux-arm64.tar.gz"),
            mk("prismlink-v0.1.7-relay-linux-arm64.tar.gz"),
            mk("prismlink-android-arm64.apk"),
            mk("prismlink-android.apk"),
        ];
        for (os, arch) in [
            ("macos", "x86_64"),
            ("windows", "aarch64"),
            ("linux", "aarch64"),
            ("linux", "riscv64"),
            ("android", "x86_64"),
        ] {
            assert_eq!(
                pick_recommended_asset(&assets, os, arch, "desktop", false),
                (None, None)
            );
        }
        assert_eq!(
            pick_recommended_asset(&assets, "linux", "arm64", "desktop", true),
            (None, None)
        );
    }

    #[test]
    fn native_assets_beat_universal_and_incompatible_formats_are_skipped() {
        let assets = [
            mk("prismlink-macos-universal2.dmg"),
            mk("prismlink-macos-x86_64.dmg"),
            mk("prismlink-linux-x64.AppImage"),
            mk("prismlink_0.1.7_arm64.deb"),
            mk("prismlink-windows-arm64.msi"),
            mk("prismlink-windows-x64.zip"),
            mk("prismlink-android-universal.apk"),
        ];
        for (os, arch, expected) in [
            ("macos", "amd64", "prismlink-macos-x86_64.dmg"),
            ("darwin", "aarch64", "prismlink-macos-universal2.dmg"),
            ("windows", "x64", "prismlink-windows-x64.zip"),
            ("linux", "aarch64", "prismlink_0.1.7_arm64.deb"),
            ("android", "arm64", "prismlink-android-universal.apk"),
        ] {
            let (asset, _) = pick_recommended_asset(&assets, os, arch, "desktop", false);
            assert_eq!(asset.unwrap().name, expected);
        }
    }

    #[test]
    fn pick_recommended_asset_matches_all_supported_platforms() {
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

    #[test]
    fn pick_recommended_asset_matches_versioned_release_assets() {
        let assets = vec![
            mk("prismlink-v0.3.0-macos-arm64.dmg"),
            mk("prismlink-v0.3.0-windows-x64.msi"),
            mk("prismlink-v0.3.0-windows-x64.zip"),
            mk("prismlink-v0.3.0-linux-x64.AppImage"),
            mk("prismlink-v0.3.0-linux-x64.deb"),
            mk("prismlink-v0.3.0-linux-x64.rpm"),
            mk("prismlink-v0.3.0-linux-x64.tar.gz"),
            mk("prismlink-v0.3.0-relay-linux-x64.tar.gz"),
            mk("prismlink-v0.3.0-relay-linux-arm64.tar.gz"),
            mk("prismlink-0.3.0-1-x86_64.pkg.tar.zst"),
            mk("prismlink-relay-0.3.0-1-x86_64.pkg.tar.zst"),
            mk("prismlink-v0.3.0-android-arm64.apk"),
        ];

        let (mac, mac_hint) = pick_recommended_asset(&assets, "macos", "aarch64", "desktop", false);
        assert_eq!(mac.unwrap().name, "prismlink-v0.3.0-macos-arm64.dmg");
        assert_eq!(mac_hint.as_deref(), Some("brew upgrade --cask prismlink"));

        let (arch, arch_hint) = pick_recommended_asset(&assets, "linux", "x86_64", "desktop", true);
        assert_eq!(arch.unwrap().name, "prismlink-0.3.0-1-x86_64.pkg.tar.zst");
        assert_eq!(arch_hint.as_deref(), Some("sudo pacman -Syu prismlink"));

        let (lin, _) = pick_recommended_asset(&assets, "linux", "x86_64", "desktop", false);
        assert_eq!(lin.unwrap().name, "prismlink-v0.3.0-linux-x64.AppImage");

        let (win, _) = pick_recommended_asset(&assets, "windows", "x86_64", "desktop", false);
        assert_eq!(win.unwrap().name, "prismlink-v0.3.0-windows-x64.msi");

        let (and, _) = pick_recommended_asset(&assets, "android", "aarch64", "android", false);
        assert_eq!(and.unwrap().name, "prismlink-v0.3.0-android-arm64.apk");
    }
}
