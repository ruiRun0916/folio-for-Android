//! Ultra-lightweight native Rust engine for Folio for Android.
//!
//! Provides virtual-origin request routing, strict Content-Security-Policy
//! hashing and Android bridge injection, one-time file-open token vaulting,
//! streaming chunked exports with SHA-256 verification, SemVer 2.0.0 update
//! checking with ABI APK selection, and atomic JSON state persistence.

pub mod assets;
pub mod csp;
pub mod export;
pub mod mime;
pub mod path;
pub mod router;
pub mod semver;
pub mod state;
pub mod updater;
pub mod vault;

#[cfg(target_os = "android")]
pub mod jni_bridge;

use serde::Serialize;

#[derive(Serialize)]
struct VersionInfo<'a> {
    engine: &'a str,
    version: &'a str,
    arch: &'a str,
    os: &'a str,
}

/// Returns build and target metadata for diagnostics as a JSON string.
pub fn version_info_json() -> String {
    let info = VersionInfo {
        engine: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        arch: std::env::consts::ARCH,
        os: std::env::consts::OS,
    };
    serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_info_is_valid_json() {
        let info = version_info_json();
        let val: serde_json::Value = serde_json::from_str(&info).unwrap();
        assert_eq!(val["engine"], "folio-android");
        assert_eq!(val["version"], env!("CARGO_PKG_VERSION"));
    }
}
