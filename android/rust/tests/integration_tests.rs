use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::thread;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use folio_android::assets::DirAssetSource;
use folio_android::csp::{build_csp, inject_android_bridge};
use folio_android::export::{cleanup_stale, ExportManager};
use folio_android::path::{is_supported_file, normalize_web_path, sanitize_filename, APP_ORIGIN};
use folio_android::router::{handle_request, SW_UNREGISTER_JS};
use folio_android::semver::SemVer;
use folio_android::state::StateStore;
use folio_android::updater::{UpdateStore, CHECK_INTERVAL_MS};
use folio_android::vault::{bytes_to_hex_lower, generate_hex_token_16, TokenVault};
use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(label: &str) -> PathBuf {
    let tok = generate_hex_token_16().unwrap();
    let d = std::env::temp_dir().join(format!("folio-int-{label}-{tok}"));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn end_to_end_real_folio_assets_and_bridge_dir() {
    let bridge_dir = temp_dir("bridge");
    fs::write(bridge_dir.join("early.js"), b"window.__FOLIO_EARLY__ = true;").unwrap();
    fs::write(bridge_dir.join("bridge.js"), b"window.__FOLIO_BRIDGE__ = true;").unwrap();

    let assets = DirAssetSource::with_bridge_dir(repo_root(), Some(&bridge_dir)).unwrap();
    let csp_cache = OnceLock::new();

    // 1. Index HTML + strict CSP + bridge injection
    let r = handle_request(&assets, "GET", &format!("{APP_ORIGIN}/"), &csp_cache);
    assert_eq!(r.status, 200);
    assert_eq!(r.mime, "text/html");
    assert_eq!(r.encoding.as_deref(), Some("utf-8"));

    let raw_index = fs::read(repo_root().join("index.html")).unwrap();
    assert_eq!(r.body, inject_android_bridge(&raw_index));

    let csp_hdr = r
        .headers
        .iter()
        .find(|(k, _)| k == "Content-Security-Policy")
        .map(|(_, v)| v.as_str())
        .unwrap();
    assert_eq!(csp_hdr, build_csp(&raw_index));

    // 2. Bridge scripts served with no-store
    let early = handle_request(
        &assets,
        "GET",
        &format!("{APP_ORIGIN}/.android/early.js"),
        &csp_cache,
    );
    assert_eq!(early.status, 200);
    assert_eq!(early.body, b"window.__FOLIO_EARLY__ = true;");
    assert!(early
        .headers
        .iter()
        .any(|(k, v)| k == "Cache-Control" && v == "no-store"));

    let bridge = handle_request(
        &assets,
        "GET",
        &format!("{APP_ORIGIN}/.android/bridge.js"),
        &csp_cache,
    );
    assert_eq!(bridge.status, 200);
    assert_eq!(bridge.body, b"window.__FOLIO_BRIDGE__ = true;");

    // 3. Representative real assets across every Folio extension category
    let samples = [
        ("/css/app.css", "text/css", Some("utf-8")),
        ("/js/main.js", "text/javascript", Some("utf-8")),
        ("/manifest.webmanifest", "application/manifest+json", Some("utf-8")),
        ("/vendor/pdfjs/pdf.min.mjs", "text/javascript", Some("utf-8")),
        ("/vendor/three/three.module.min.js", "text/javascript", Some("utf-8")),
        ("/fonts/folio-serif.woff2", "font/woff2", None),
        ("/icons/icon-192.png", "image/png", None),
        ("/assets/oak.webp", "image/webp", None),
        ("/assets/type/garamond-r.bin", "application/octet-stream", None),
        ("/assets/catalogue/standard.txt", "text/plain", Some("utf-8")),
        (
            "/vendor/pdfjs/standard_fonts/FoxitSerif.pfb",
            "application/x-font-type1",
            None,
        ),
        (
            "/vendor/pdfjs/standard_fonts/LiberationSans-Regular.ttf",
            "font/ttf",
            None,
        ),
        (
            "/vendor/pdfjs/cmaps/Adobe-GB1-UCS2.bcmap",
            "application/octet-stream",
            None,
        ),
    ];
    for (p, expected_mime, expected_enc) in samples {
        let resp = handle_request(&assets, "GET", &format!("{APP_ORIGIN}{p}"), &csp_cache);
        assert_eq!(resp.status, 200, "asset {p} should load");
        assert_eq!(resp.mime, expected_mime, "mime mismatch for {p}");
        assert_eq!(resp.encoding.as_deref(), expected_enc, "encoding mismatch for {p}");
        assert!(!resp.body.is_empty(), "empty body for {p}");
    }

    // 4. `/sw.js` returns self-unregistering worker
    let sw = handle_request(&assets, "GET", &format!("{APP_ORIGIN}/sw.js"), &csp_cache);
    assert_eq!(sw.status, 200);
    assert_eq!(sw.body, SW_UNREGISTER_JS.as_bytes());

    let _ = fs::remove_dir_all(&bridge_dir);
}

#[test]
fn concurrent_vault_consumption_allows_exactly_one_winner() {
    let vault = Arc::new(TokenVault::new());
    let token = vault
        .register("/tmp/book.pdf".into(), "book.pdf".into(), String::new())
        .unwrap();

    let mut handles = Vec::new();
    for _ in 0..16 {
        let v = Arc::clone(&vault);
        let t = token.clone();
        handles.push(thread::spawn(move || v.consume(&t).is_some()));
    }

    let winners: usize = handles
        .into_iter()
        .map(|h| usize::from(h.join().unwrap()))
        .sum();
    assert_eq!(winners, 1, "one-time token must only succeed once under contention");
}

#[test]
fn streaming_export_handles_large_multi_chunk_payload_and_cleanup() {
    let cache_dir = temp_dir("export");
    let mgr = ExportManager::new(&cache_dir);

    let mut payload = b"PK\x03\x04".to_vec();
    for i in 0u32..4096 {
        payload.extend_from_slice(&i.to_le_bytes());
    }

    let id = mgr
        .begin("folio-library-backup.zip", "application/zip", payload.len() as i64)
        .unwrap();

    for chunk in payload.chunks(1024) {
        mgr.write_chunk(&id, &BASE64.encode(chunk)).unwrap();
    }

    let result = mgr.finish(&id);
    assert!(result.ok);
    assert_eq!(result.bytes, payload.len() as u64);
    assert_eq!(result.detected_format, "zip");
    assert_eq!(
        result.sha256,
        bytes_to_hex_lower(&Sha256::digest(&payload))
    );
    assert_eq!(fs::read(&result.path).unwrap(), payload);

    assert_eq!(cleanup_stale(&cache_dir, 0), 1);
    let _ = fs::remove_dir_all(&cache_dir);
}

#[test]
fn state_updater_semver_and_path_invariants() {
    let files_dir = temp_dir("state-updater");
    let state = StateStore::new(&files_dir, false);
    let updates = UpdateStore::new(&files_dir);

    assert!(!state.get().low_ram_mode);
    state
        .merge_patch_json(r#"{"low_ram_mode":true,"auto_check_updates":false}"#)
        .unwrap();
    updates
        .set_auto_check(state.get().auto_check_updates)
        .unwrap();
    assert!(!updates.should_auto_check(CHECK_INTERVAL_MS * 10));

    assert!(SemVer::parse("1.2.0").unwrap() > SemVer::parse("android-v1.2.0-rc.1").unwrap());
    assert_eq!(
        SemVer::parse("v1.2.0+r1").unwrap(),
        SemVer::parse("android-v1.2.0+r2").unwrap()
    );

    assert!(is_supported_file("novel.EPUB"));
    assert!(!is_supported_file("installer.apk"));
    assert_eq!(normalize_web_path("/..%2f..%2fpackage.json"), None);
    assert_eq!(sanitize_filename("../bad/name:1?.pdf"), "name_1_.pdf");

    let _ = fs::remove_dir_all(&files_dir);
}
