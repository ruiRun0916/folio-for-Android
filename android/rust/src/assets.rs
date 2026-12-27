//! Asset source abstraction: filesystem directory source for host/tests and
//! zero-dependency raw NDK `AAssetManager` source on Android.

use std::fs;
use std::path::{Path, PathBuf};

/// Abstraction over packaged web assets (`index.html`, `js/*`, `assets/*`, `.android/*`).
pub trait AssetSource: Send + Sync {
    /// Reads the raw bytes of a normalized relative asset path (e.g. `"js/main.js"`).
    fn read_asset(&self, rel_path: &str) -> Option<Vec<u8>>;
}

/// Filesystem-backed asset source used by unit tests and the host test server.
///
/// Supports an optional separate `bridge_dir` for `.android/*` scripts so tests can
/// serve the unmodified Folio web repository alongside `android/bridge/`.
pub struct DirAssetSource {
    web_root: PathBuf,
    bridge_dir: Option<PathBuf>,
}

impl DirAssetSource {
    pub fn new(web_root: impl AsRef<Path>) -> Result<Self, String> {
        let canonical = fs::canonicalize(web_root.as_ref())
            .map_err(|e| format!("failed to canonicalize web root: {e}"))?;
        Ok(Self {
            web_root: canonical,
            bridge_dir: None,
        })
    }

    pub fn with_bridge_dir(
        web_root: impl AsRef<Path>,
        bridge_dir: Option<impl AsRef<Path>>,
    ) -> Result<Self, String> {
        let mut src = Self::new(web_root)?;
        if let Some(bdir) = bridge_dir {
            let canonical = fs::canonicalize(bdir.as_ref())
                .map_err(|e| format!("failed to canonicalize bridge dir: {e}"))?;
            src.bridge_dir = Some(canonical);
        }
        Ok(src)
    }

    fn read_confined(root: &Path, rel: &str) -> Option<Vec<u8>> {
        if rel.is_empty() || rel.starts_with('/') || rel.contains('\0') || rel.contains('\\') {
            return None;
        }
        let candidate = root.join(rel);
        let canonical = fs::canonicalize(&candidate).ok()?;
        // Defense-in-depth: ensure symlinks/paths cannot escape root.
        if !canonical.starts_with(root) {
            return None;
        }
        let meta = fs::metadata(&canonical).ok()?;
        if !meta.is_file() {
            return None;
        }
        fs::read(&canonical).ok()
    }
}

impl AssetSource for DirAssetSource {
    fn read_asset(&self, rel_path: &str) -> Option<Vec<u8>> {
        if let Some(sub) = rel_path.strip_prefix("android-bridge/") {
            if let Some(ref bdir) = self.bridge_dir {
                if let Some(bytes) = Self::read_confined(bdir, sub) {
                    return Some(bytes);
                }
            }
        }
        Self::read_confined(&self.web_root, rel_path)
    }
}

/// Raw NDK `AAssetManager`-backed asset reader on Android (`web/<rel_path>` inside APK assets).
#[cfg(target_os = "android")]
pub mod ndk {
    use std::ffi::{c_char, c_int, c_void, CString};

    use jni::objects::GlobalRef;

    use super::AssetSource;

    const AASSET_MODE_BUFFER: c_int = 3;
    const MAX_ASSET_BYTES: i64 = 256 * 1024 * 1024;

    #[repr(C)]
    pub struct AAssetManager {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct AAsset {
        _private: [u8; 0],
    }

    #[link(name = "android")]
    extern "C" {
        pub fn AAssetManager_fromJava(
            env: *mut jni::sys::JNIEnv,
            asset_manager: jni::sys::jobject,
        ) -> *mut AAssetManager;

        fn AAssetManager_open(
            mgr: *mut AAssetManager,
            filename: *const c_char,
            mode: c_int,
        ) -> *mut AAsset;

        fn AAsset_getLength64(asset: *mut AAsset) -> i64;

        fn AAsset_read(asset: *mut AAsset, buf: *mut c_void, count: usize) -> c_int;

        fn AAsset_close(asset: *mut AAsset);
    }

    struct AssetGuard(*mut AAsset);

    impl Drop for AssetGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    AAsset_close(self.0);
                }
            }
        }
    }

    /// Android APK asset reader backed by `AAssetManager`.
    ///
    /// Holds a `GlobalRef` to the Java `AssetManager` so the underlying native
    /// pointer remains valid for the entire lifetime of the process.
    pub struct NdkAssetSource {
        mgr: *mut AAssetManager,
        _java_ref: GlobalRef,
    }

    // SAFETY: Android's `AAssetManager` is explicitly thread-safe for concurrent
    // `AAssetManager_open` / `AAsset_read` / `AAsset_close` operations, and `_java_ref`
    // keeps the underlying Java `AssetManager` alive across threads.
    unsafe impl Send for NdkAssetSource {}
    unsafe impl Sync for NdkAssetSource {}

    impl NdkAssetSource {
        /// Wraps a non-null `AAssetManager` pointer together with its pinned Java `GlobalRef`.
        ///
        /// # Safety
        /// `mgr` must be a valid non-null pointer returned by `AAssetManager_fromJava`
        /// for the `AssetManager` object referenced by `java_ref`.
        pub unsafe fn from_raw(mgr: *mut AAssetManager, java_ref: GlobalRef) -> Option<Self> {
            if mgr.is_null() {
                return None;
            }
            Some(Self {
                mgr,
                _java_ref: java_ref,
            })
        }
    }

    impl AssetSource for NdkAssetSource {
        fn read_asset(&self, rel_path: &str) -> Option<Vec<u8>> {
            if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.contains('\0') {
                return None;
            }
            let apk_path = format!("web/{rel_path}");
            let c_path = CString::new(apk_path).ok()?;

            let raw_asset = unsafe {
                AAssetManager_open(self.mgr, c_path.as_ptr(), AASSET_MODE_BUFFER)
            };
            if raw_asset.is_null() {
                return None;
            }
            let asset = AssetGuard(raw_asset);

            let len64 = unsafe { AAsset_getLength64(asset.0) };
            if !(0..=MAX_ASSET_BYTES).contains(&len64) {
                return None;
            }
            let len = len64 as usize;
            let mut buf = vec![0u8; len];
            let mut offset = 0usize;

            while offset < len {
                let n = unsafe {
                    AAsset_read(
                        asset.0,
                        buf.as_mut_ptr().add(offset) as *mut c_void,
                        len - offset,
                    )
                };
                if n <= 0 {
                    return None;
                }
                offset += n as usize;
            }

            Some(buf)
        }
    }
}
