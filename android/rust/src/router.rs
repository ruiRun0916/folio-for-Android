//! HTTP request router for Folio's virtual Android WebView origin
//! (`https://appassets.androidplatform.net`).

use std::sync::OnceLock;

use crate::assets::AssetSource;
use crate::csp;
use crate::mime::resolve_mime;
use crate::path::{decode_safe_url_path, normalize_web_path, parse_app_url};

/// Self-unregistering Service Worker script served at `/sw.js`.
///
/// Prevents WebView's Service Worker cache from duplicating ~48 MB of APK-bundled
/// web assets inside the app's private data directory.
pub const SW_UNREGISTER_JS: &str = "self.addEventListener('install',()=>self.skipWaiting());self.addEventListener('activate',e=>e.waitUntil(caches.keys().then(ks=>Promise.all(ks.map(k=>caches.delete(k)))).then(()=>self.registration.unregister())));";

/// Platform-agnostic HTTP response produced by [`handle_request`].
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: i32,
    pub mime: String,
    pub encoding: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn not_found(is_head: bool) -> Self {
        Self {
            status: 404,
            mime: "text/plain".to_string(),
            encoding: Some("utf-8".to_string()),
            headers: vec![
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                ("Cache-Control".to_string(), "no-store".to_string()),
            ],
            body: if is_head {
                Vec::new()
            } else {
                b"Not found".to_vec()
            },
        }
    }

    fn method_not_allowed() -> Self {
        Self {
            status: 405,
            mime: "text/plain".to_string(),
            encoding: Some("utf-8".to_string()),
            headers: vec![
                ("Allow".to_string(), "GET, HEAD".to_string()),
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                ("Cache-Control".to_string(), "no-store".to_string()),
            ],
            body: b"Method not allowed".to_vec(),
        }
    }
}

/// Routes a virtual-origin request against `assets` with strict origin validation,
/// traversal rejection, CSP enforcement, and Android bridge injection.
pub fn handle_request(
    assets: &dyn AssetSource,
    method: &str,
    url: &str,
    cached_csp: &OnceLock<String>,
) -> HttpResponse {
    let is_head = method.eq_ignore_ascii_case("HEAD");
    let is_get = method.eq_ignore_ascii_case("GET");
    if !is_get && !is_head {
        return HttpResponse::method_not_allowed();
    }

    let Some(raw_path) = parse_app_url(url) else {
        return HttpResponse::not_found(is_head);
    };

    // Strictly decode and reject traversal, null bytes, backslashes, or double-encoding
    // before inspecting special route prefixes.
    let Some(decoded_path) = decode_safe_url_path(raw_path) else {
        return HttpResponse::not_found(is_head);
    };

    // 1. Self-unregistering service worker at `/sw.js`.
    if decoded_path == "/sw.js" {
        return HttpResponse {
            status: 200,
            mime: "text/javascript".to_string(),
            encoding: Some("utf-8".to_string()),
            headers: vec![
                ("Cache-Control".to_string(), "no-store".to_string()),
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                (
                    "Cross-Origin-Resource-Policy".to_string(),
                    "same-origin".to_string(),
                ),
            ],
            body: if is_head {
                Vec::new()
            } else {
                SW_UNREGISTER_JS.as_bytes().to_vec()
            },
        };
    }

    // 2. `/.open/...` is exclusively served via single-use token streaming (`nativeConsumeFileToken`).
    // Any request reaching `handle_request` (e.g. unknown or replayed token) returns 404.
    if decoded_path == "/.open" || decoded_path.starts_with("/.open/") {
        return HttpResponse::not_found(is_head);
    }

    // 3. Android bridge scripts (`/.android/early.js` and `/.android/bridge.js`).
    if decoded_path == "/.android" || decoded_path.starts_with("/.android/") {
        let rel = match decoded_path.as_str() {
            "/.android/early.js" => "android-bridge/early.js",
            "/.android/bridge.js" => "android-bridge/bridge.js",
            _ => return HttpResponse::not_found(is_head),
        };
        let Some(body) = assets.read_asset(rel) else {
            return HttpResponse::not_found(is_head);
        };
        return HttpResponse {
            status: 200,
            mime: "text/javascript".to_string(),
            encoding: Some("utf-8".to_string()),
            headers: vec![
                ("Cache-Control".to_string(), "no-store".to_string()),
                ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
                (
                    "Cross-Origin-Resource-Policy".to_string(),
                    "same-origin".to_string(),
                ),
            ],
            body: if is_head { Vec::new() } else { body },
        };
    }

    // 4. Normal packaged web assets.
    let Some(rel_path) = normalize_web_path(raw_path) else {
        return HttpResponse::not_found(is_head);
    };

    // Defense-in-depth: never fall through to internal dot-namespaces.
    if rel_path == ".open"
        || rel_path.starts_with(".open/")
        || rel_path == "android-bridge"
        || rel_path.starts_with("android-bridge/")
    {
        return HttpResponse::not_found(is_head);
    }

    let Some(raw_bytes) = assets.read_asset(&rel_path) else {
        return HttpResponse::not_found(is_head);
    };

    let mime_info = resolve_mime(&rel_path);
    let mut headers = vec![
        ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
        (
            "Cross-Origin-Resource-Policy".to_string(),
            "same-origin".to_string(),
        ),
    ];

    let body = if rel_path == "index.html" {
        let policy = cached_csp.get_or_init(|| csp::build_csp(&raw_bytes));
        headers.push(("Content-Security-Policy".to_string(), policy.clone()));
        headers.push(("Cache-Control".to_string(), "no-cache".to_string()));
        if is_head {
            Vec::new()
        } else {
            csp::inject_android_bridge(&raw_bytes)
        }
    } else {
        // Attach the strict CSP to JS/MJS worker responses when available (matching desktop/main.cjs).
        if mime_info.mime == "text/javascript" {
            let policy = cached_csp.get().cloned().or_else(|| {
                assets
                    .read_asset("index.html")
                    .map(|idx| cached_csp.get_or_init(|| csp::build_csp(&idx)).clone())
            });
            if let Some(p) = policy {
                headers.push(("Content-Security-Policy".to_string(), p));
            }
        }
        if is_head {
            Vec::new()
        } else {
            raw_bytes
        }
    };

    HttpResponse {
        status: 200,
        mime: mime_info.mime.to_string(),
        encoding: mime_info.encoding.map(str::to_string),
        headers,
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::DirAssetSource;
    use std::collections::HashMap;

    struct MapAssets(HashMap<String, Vec<u8>>);

    impl AssetSource for MapAssets {
        fn read_asset(&self, rel_path: &str) -> Option<Vec<u8>> {
            self.0.get(rel_path).cloned()
        }
    }

    fn header<'a>(resp: &'a HttpResponse, name: &str) -> Option<&'a str> {
        resp.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn serves_real_folio_repo_assets_with_csp_and_bridge() {
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let assets = DirAssetSource::new(&repo_root).expect("repo root asset source");
        let csp_cache = OnceLock::new();

        // Root `/` serves index.html with CSP + bridge injection
        let root = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/",
            &csp_cache,
        );
        assert_eq!(root.status, 200);
        assert_eq!(root.mime, "text/html");
        assert_eq!(root.encoding.as_deref(), Some("utf-8"));
        assert!(header(&root, "Content-Security-Policy")
            .unwrap()
            .contains("script-src 'self' 'wasm-unsafe-eval' 'sha256-"));
        assert_eq!(header(&root, "X-Content-Type-Options"), Some("nosniff"));
        assert_eq!(
            header(&root, "Cross-Origin-Resource-Policy"),
            Some("same-origin")
        );
        let html = std::str::from_utf8(&root.body).unwrap();
        assert!(html.contains(r#"<script src="/.android/early.js"></script>"#));
        assert!(html.contains(r#"<script defer src="/.android/bridge.js"></script>"#));

        // HEAD returns 200 with empty body
        let head = handle_request(
            &assets,
            "HEAD",
            "https://appassets.androidplatform.net/",
            &csp_cache,
        );
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());

        // JS module & pdf.js worker
        let main_js = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/js/main.js",
            &csp_cache,
        );
        assert_eq!(main_js.status, 200);
        assert_eq!(main_js.mime, "text/javascript");
        assert_eq!(main_js.encoding.as_deref(), Some("utf-8"));
        assert!(!main_js.body.is_empty());

        let pdf_worker = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/vendor/pdfjs/pdf.worker.min.mjs",
            &csp_cache,
        );
        assert_eq!(pdf_worker.status, 200);
        assert_eq!(pdf_worker.mime, "text/javascript");

        // Binary asset has encoding = None
        let font = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/fonts/folio-serif.woff2",
            &csp_cache,
        );
        assert_eq!(font.status, 200);
        assert_eq!(font.mime, "font/woff2");
        assert_eq!(font.encoding, None);

        // Catalogue txt preserves exact LF bytes
        let cat = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/assets/catalogue/standard.txt",
            &csp_cache,
        );
        assert_eq!(cat.status, 200);
        assert_eq!(cat.mime, "text/plain");
        assert!(!cat.body.contains(&b'\r'));

        // `/sw.js` returns self-unregistering worker (NOT repo sw.js)
        let sw = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/sw.js",
            &csp_cache,
        );
        assert_eq!(sw.status, 200);
        assert_eq!(sw.mime, "text/javascript");
        assert_eq!(header(&sw, "Cache-Control"), Some("no-store"));
        assert_eq!(std::str::from_utf8(&sw.body).unwrap(), SW_UNREGISTER_JS);

        // `/.open/none` returns 404
        let open_none = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/.open/none",
            &csp_cache,
        );
        assert_eq!(open_none.status, 404);

        // Path traversal attacks return 404
        for bad_url in [
            "https://appassets.androidplatform.net/..%2f..%2fpackage.json",
            "https://appassets.androidplatform.net/%2e%2e/package.json",
            "https://appassets.androidplatform.net/%252e%252e/package.json",
            "https://appassets.androidplatform.net/js/../../index.html",
            "https://evil.example.com/index.html",
        ] {
            let r = handle_request(&assets, "GET", bad_url, &csp_cache);
            assert_eq!(r.status, 404, "expected 404 for {bad_url}");
        }

        // POST returns 405
        let post = handle_request(
            &assets,
            "POST",
            "https://appassets.androidplatform.net/",
            &csp_cache,
        );
        assert_eq!(post.status, 405);
    }

    #[test]
    fn serves_android_bridge_scripts_with_no_store_and_blocks_other_android_paths() {
        let mut map = HashMap::new();
        map.insert("android-bridge/early.js".to_string(), b"// early".to_vec());
        map.insert("android-bridge/bridge.js".to_string(), b"// bridge".to_vec());
        map.insert("android-bridge/secret.js".to_string(), b"// secret".to_vec());
        let assets = MapAssets(map);
        let csp_cache = OnceLock::new();

        for (url, expected) in [
            ("https://appassets.androidplatform.net/.android/early.js", "// early"),
            ("https://appassets.androidplatform.net/.android/bridge.js", "// bridge"),
        ] {
            let r = handle_request(&assets, "GET", url, &csp_cache);
            assert_eq!(r.status, 200);
            assert_eq!(r.mime, "text/javascript");
            assert_eq!(r.encoding.as_deref(), Some("utf-8"));
            assert_eq!(header(&r, "Cache-Control"), Some("no-store"));
            assert_eq!(std::str::from_utf8(&r.body).unwrap(), expected);
        }

        let secret = handle_request(
            &assets,
            "GET",
            "https://appassets.androidplatform.net/.android/secret.js",
            &csp_cache,
        );
        assert_eq!(secret.status, 404);
    }
}
