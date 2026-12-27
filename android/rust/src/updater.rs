//! GitHub Releases update checker, ABI APK selector, and atomic 24h cadence persistence.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::semver::SemVer;
use crate::state::atomic_write;

/// Minimum automatic update-check cadence (24 hours in milliseconds).
pub const CHECK_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;

fn default_true() -> bool {
    true
}

/// Persistent update settings stored in `<filesDir>/updates.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdatePrefs {
    #[serde(default = "default_true")]
    pub auto_check: bool,
    #[serde(default)]
    pub last_check_ms: i64,
    #[serde(default)]
    pub dismissed_version: Option<String>,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            auto_check: true,
            last_check_ms: 0,
            dismissed_version: None,
        }
    }
}

/// GitHub Release asset descriptor.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// Subset of the GitHub Releases API response payload.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

/// JSON-serializable result returned to Android/Kotlin after evaluating a release payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub ok: bool,
    pub update_available: bool,
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub release_url: String,
    pub apk_url: Option<String>,
    pub apk_name: Option<String>,
    pub apk_size: Option<u64>,
    pub release_notes: String,
    pub dismissed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl UpdateCheckResult {
    fn error_result(current_version: &str, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: String::new(),
            tag_name: String::new(),
            release_url: String::new(),
            apk_url: None,
            apk_name: None,
            apk_size: None,
            release_notes: String::new(),
            dismissed: false,
            error: Some(message.into()),
        }
    }
}

/// Selects the best `.apk` asset from a GitHub release for `device_abi`.
///
/// Priority:
/// 1. Exact ABI match (`arm64-v8a`, `armeabi-v7a`, `x86_64`)
/// 2. `universal` APK
/// 3. Generic `.apk` (without a mismatched ABI tag), else any `.apk`
pub fn select_apk_asset<'a>(
    assets: &'a [GitHubAsset],
    device_abi: &str,
) -> Option<&'a GitHubAsset> {
    let apks: Vec<&GitHubAsset> = assets
        .iter()
        .filter(|a| a.name.to_ascii_lowercase().ends_with(".apk"))
        .collect();

    if apks.is_empty() {
        return None;
    }

    let abi_lower = device_abi.trim().to_ascii_lowercase();
    if !abi_lower.is_empty() {
        if let Some(hit) = apks.iter().find(|a| matches_abi(&a.name, &abi_lower)) {
            return Some(*hit);
        }
    }

    if let Some(hit) = apks
        .iter()
        .find(|a| a.name.to_ascii_lowercase().contains("universal"))
    {
        return Some(*hit);
    }

    // Prefer an APK without another specific ABI marker before falling back to any `.apk`.
    if let Some(hit) = apks.iter().find(|a| !has_any_specific_abi(&a.name)) {
        return Some(*hit);
    }

    apks.first().copied()
}

fn matches_abi(asset_name: &str, abi_lower: &str) -> bool {
    let name = asset_name.to_ascii_lowercase();
    match abi_lower {
        "arm64-v8a" => name.contains("arm64-v8a") || name.contains("arm64") || name.contains("aarch64"),
        "armeabi-v7a" => name.contains("armeabi-v7a") || name.contains("armv7"),
        "x86_64" => name.contains("x86_64") || name.contains("x86-64") || name.contains("amd64"),
        "x86" => {
            (name.contains("x86") && !name.contains("x86_64") && !name.contains("x86-64"))
                || name.contains("i686")
        }
        other => name.contains(other),
    }
}

fn has_any_specific_abi(asset_name: &str) -> bool {
    let name = asset_name.to_ascii_lowercase();
    name.contains("arm64-v8a")
        || name.contains("arm64")
        || name.contains("aarch64")
        || name.contains("armeabi-v7a")
        || name.contains("armv7")
        || name.contains("x86_64")
        || name.contains("x86-64")
        || name.contains("x86")
}

/// Thread-safe updater preferences store backed by `<filesDir>/updates.json`.
pub struct UpdateStore {
    file_path: PathBuf,
    prefs: Mutex<UpdatePrefs>,
}

impl UpdateStore {
    pub fn new(files_dir: &Path) -> Self {
        let file_path = files_dir.join("updates.json");
        let initial = fs::read_to_string(&file_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<UpdatePrefs>(&raw).ok())
            .unwrap_or_default();

        Self {
            file_path,
            prefs: Mutex::new(initial),
        }
    }

    pub fn prefs(&self) -> UpdatePrefs {
        self.prefs.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Returns `true` if auto-checking is enabled and at least 24 hours have elapsed
    /// since the last recorded check.
    pub fn should_auto_check(&self, now_ms: i64) -> bool {
        let prefs = self.prefs();
        if !prefs.auto_check {
            return false;
        }
        if prefs.last_check_ms <= 0 {
            return true;
        }
        now_ms.saturating_sub(prefs.last_check_ms) >= CHECK_INTERVAL_MS
    }

    /// Persists the timestamp of the latest update check atomically.
    pub fn record_check(&self, now_ms: i64) -> Result<(), String> {
        let mut guard = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.clone();
        next.last_check_ms = now_ms;
        self.save_locked(&mut guard, next)
    }

    /// Persists a dismissed version string atomically (empty string clears dismissal).
    pub fn dismiss_version(&self, version: &str) -> Result<(), String> {
        let mut guard = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.clone();
        let trimmed = version.trim();
        next.dismissed_version = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        self.save_locked(&mut guard, next)
    }

    /// Updates the `auto_check` flag atomically.
    pub fn set_auto_check(&self, enabled: bool) -> Result<(), String> {
        let mut guard = self.prefs.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = guard.clone();
        next.auto_check = enabled;
        self.save_locked(&mut guard, next)
    }

    fn save_locked(
        &self,
        guard: &mut UpdatePrefs,
        next: UpdatePrefs,
    ) -> Result<(), String> {
        let json = serde_json::to_string(&next)
            .map_err(|e| format!("failed to serialize updates.json: {e}"))?;
        atomic_write(&self.file_path, json.as_bytes())?;
        *guard = next;
        Ok(())
    }

    /// Evaluates a GitHub Releases API JSON payload against `current_version` and `device_abi`.
    ///
    /// Supports either a single release object (`/releases/latest`) or a release list (`/releases`).
    pub fn check_release_json(
        &self,
        release_json: &str,
        current_version: &str,
        device_abi: &str,
        force: bool,
    ) -> UpdateCheckResult {
        let current = match SemVer::parse(current_version) {
            Ok(v) => v,
            Err(e) => {
                return UpdateCheckResult::error_result(
                    current_version,
                    format!("invalid current version: {e}"),
                );
            }
        };

        let release = match parse_release(release_json) {
            Ok(Some(r)) => r,
            Ok(None) => {
                return UpdateCheckResult {
                    ok: true,
                    update_available: false,
                    current_version: current.canonical_string(),
                    latest_version: current.canonical_string(),
                    tag_name: String::new(),
                    release_url: String::new(),
                    apk_url: None,
                    apk_name: None,
                    apk_size: None,
                    release_notes: String::new(),
                    dismissed: false,
                    error: None,
                };
            }
            Err(e) => return UpdateCheckResult::error_result(current_version, e),
        };

        if release.draft || release.prerelease {
            return UpdateCheckResult {
                ok: true,
                update_available: false,
                current_version: current.canonical_string(),
                latest_version: release.tag_name.clone(),
                tag_name: release.tag_name,
                release_url: release.html_url,
                apk_url: None,
                apk_name: None,
                apk_size: None,
                release_notes: release.body.unwrap_or_default(),
                dismissed: false,
                error: None,
            };
        }

        let latest = match SemVer::parse(&release.tag_name) {
            Ok(v) => v,
            Err(e) => {
                return UpdateCheckResult::error_result(
                    current_version,
                    format!("invalid release tag '{}': {e}", release.tag_name),
                );
            }
        };

        let latest_str = latest.canonical_string();
        let is_newer = latest > current;

        let prefs = self.prefs();
        let is_dismissed = prefs
            .dismissed_version
            .as_deref()
            .map(|d| {
                d == latest_str
                    || d == release.tag_name
                    || SemVer::parse(d).map(|dv| dv == latest).unwrap_or(false)
            })
            .unwrap_or(false);

        let update_available = is_newer && (force || !is_dismissed);
        let asset = select_apk_asset(&release.assets, device_abi);

        UpdateCheckResult {
            ok: true,
            update_available,
            current_version: current.canonical_string(),
            latest_version: latest_str,
            tag_name: release.tag_name,
            release_url: release.html_url,
            apk_url: asset.map(|a| a.browser_download_url.clone()),
            apk_name: asset.map(|a| a.name.clone()),
            apk_size: asset.and_then(|a| a.size),
            release_notes: release.body.unwrap_or_default(),
            dismissed: is_newer && is_dismissed && !force,
            error: None,
        }
    }
}

fn parse_release(json: &str) -> Result<Option<GitHubRelease>, String> {
    if let Ok(single) = serde_json::from_str::<GitHubRelease>(json) {
        return Ok(Some(single));
    }
    if let Ok(list) = serde_json::from_str::<Vec<GitHubRelease>>(json) {
        let chosen = list.into_iter().find(|r| !r.draft && !r.prerelease);
        return Ok(chosen);
    }
    Err("invalid GitHub release JSON payload".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::generate_hex_token_16;

    const SAMPLE_RELEASE: &str = r#"{
        "tag_name": "android-v1.2.0",
        "html_url": "https://github.com/ruiRun0916/folio-for-Android/releases/tag/android-v1.2.0",
        "body": "Faster page turns and stylus polish.",
        "prerelease": false,
        "draft": false,
        "assets": [
            { "name": "SHA256SUMS.txt", "browser_download_url": "https://example.com/SHA256SUMS.txt", "size": 256 },
            { "name": "folio-android-v1.2.0-armeabi-v7a.apk", "browser_download_url": "https://example.com/v7a.apk", "size": 52000000 },
            { "name": "folio-android-v1.2.0-arm64-v8a.apk", "browser_download_url": "https://example.com/arm64.apk", "size": 54000000 },
            { "name": "folio-android-v1.2.0-universal.apk", "browser_download_url": "https://example.com/universal.apk", "size": 60000000 }
        ]
    }"#;

    fn temp_files_dir() -> PathBuf {
        let id = generate_hex_token_16().unwrap();
        let dir = std::env::temp_dir().join(format!("folio-updater-test-{id}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn selects_best_apk_for_each_abi() {
        let dir = temp_files_dir();
        let store = UpdateStore::new(&dir);

        let r_arm64 = store.check_release_json(SAMPLE_RELEASE, "1.0.0", "arm64-v8a", false);
        assert!(r_arm64.ok);
        assert!(r_arm64.update_available);
        assert_eq!(r_arm64.latest_version, "1.2.0");
        assert_eq!(r_arm64.apk_url.as_deref(), Some("https://example.com/arm64.apk"));

        let r_v7 = store.check_release_json(SAMPLE_RELEASE, "1.0.0", "armeabi-v7a", false);
        assert_eq!(r_v7.apk_url.as_deref(), Some("https://example.com/v7a.apk"));

        // x86_64 not present -> falls back to universal
        let r_x64 = store.check_release_json(SAMPLE_RELEASE, "1.0.0", "x86_64", false);
        assert_eq!(r_x64.apk_url.as_deref(), Some("https://example.com/universal.apk"));

        // Fallback to any .apk when no ABI/universal markers exist
        let single_apk = r#"{
            "tag_name": "v2.0.0",
            "html_url": "https://example.com/rel",
            "assets": [{ "name": "folio.apk", "browser_download_url": "https://example.com/folio.apk" }]
        }"#;
        let r_any = store.check_release_json(single_apk, "1.0.0", "arm64-v8a", false);
        assert_eq!(r_any.apk_url.as_deref(), Some("https://example.com/folio.apk"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_24h_cadence_and_dismissal_persistence() {
        let dir = temp_files_dir();
        let store = UpdateStore::new(&dir);

        let t0 = 1_700_000_000_000i64;
        assert!(store.should_auto_check(t0));
        store.record_check(t0).unwrap();
        assert!(!store.should_auto_check(t0 + CHECK_INTERVAL_MS - 1));
        assert!(store.should_auto_check(t0 + CHECK_INTERVAL_MS));

        // Dismiss version 1.2.0
        store.dismiss_version("1.2.0").unwrap();
        let auto_res = store.check_release_json(SAMPLE_RELEASE, "1.0.0", "arm64-v8a", false);
        assert!(!auto_res.update_available);
        assert!(auto_res.dismissed);

        // Forced check ignores dismissal
        let force_res = store.check_release_json(SAMPLE_RELEASE, "1.0.0", "arm64-v8a", true);
        assert!(force_res.update_available);
        assert!(!force_res.dismissed);

        // Reload verifies atomic persistence
        let reloaded = UpdateStore::new(&dir);
        assert_eq!(reloaded.prefs().last_check_ms, t0);
        assert_eq!(reloaded.prefs().dismissed_version.as_deref(), Some("1.2.0"));

        // Disabling auto_check prevents auto checks
        reloaded.set_auto_check(false).unwrap();
        assert!(!reloaded.should_auto_check(t0 + 10 * CHECK_INTERVAL_MS));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignores_same_older_draft_and_prerelease() {
        let dir = temp_files_dir();
        let store = UpdateStore::new(&dir);

        let same = store.check_release_json(SAMPLE_RELEASE, "1.2.0", "arm64-v8a", true);
        assert!(same.ok);
        assert!(!same.update_available);

        let newer_local = store.check_release_json(SAMPLE_RELEASE, "1.3.0", "arm64-v8a", true);
        assert!(!newer_local.update_available);

        let pre = r#"{"tag_name":"v9.0.0-beta.1","prerelease":true,"draft":false,"assets":[]}"#;
        let pre_res = store.check_release_json(pre, "1.0.0", "arm64-v8a", true);
        assert!(pre_res.ok);
        assert!(!pre_res.update_available);

        let _ = fs::remove_dir_all(&dir);
    }
}
