//! Content-Security-Policy builder and Android bridge HTML injection.
//!
//! Mirrors `desktop/main.cjs:makePolicy()` by hashing inline `<script>` blocks
//! (excluding `<script ... src=...>` tags) with SHA-256 base64 digests so that
//! Folio runs under a strict CSP with zero `'unsafe-inline'` for scripts.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use sha2::{Digest, Sha256};

const MAIN_SCRIPT_TAG: &str = r#"<script type="module" src="js/main.js"></script>"#;
const EARLY_BRIDGE_TAG: &str = r#"<script src="/.android/early.js"></script>"#;
const DEFER_BRIDGE_TAG: &str = r#"<script defer src="/.android/bridge.js"></script>"#;

/// Extracts SHA-256 CSP hashes (`'sha256-...'`) for every inline `<script>` block
/// in `html` that does not carry a `src=` attribute.
pub fn inline_script_hashes(html: &[u8]) -> Vec<String> {
    let mut hashes = Vec::new();
    let mut pos = 0;

    while pos < html.len() {
        let Some(rel_start) = find_ascii_case_insensitive(&html[pos..], b"<script") else {
            break;
        };
        let tag_start = pos + rel_start;
        let after_name = tag_start + b"<script".len();

        // Ensure `<script` is followed by tag boundary (whitespace, `>`, or `/`).
        if after_name >= html.len() {
            break;
        }
        let next_b = html[after_name];
        if !(next_b == b'>' || next_b == b'/' || next_b.is_ascii_whitespace()) {
            pos = after_name;
            continue;
        }

        // Find end of opening `<script ...>` respecting quoted attribute values.
        let Some(open_end) = find_tag_end(html, after_name) else {
            break;
        };

        let attrs = &html[after_name..open_end];
        let content_start = open_end + 1;

        // Find matching `</script ...>`.
        let Some((close_start, close_end)) = find_closing_script(html, content_start) else {
            break;
        };

        if !has_src_attribute(attrs) {
            let body = &html[content_start..close_start];
            let digest = Sha256::digest(body);
            let encoded = BASE64.encode(digest);
            hashes.push(format!("'sha256-{encoded}'"));
        }

        pos = close_end;
    }

    hashes
}

/// Builds the strict Content-Security-Policy header from raw `index.html` bytes.
pub fn build_csp(html: &[u8]) -> String {
    let hashes = inline_script_hashes(html);
    let script_src = if hashes.is_empty() {
        "script-src 'self' 'wasm-unsafe-eval'".to_string()
    } else {
        format!("script-src 'self' 'wasm-unsafe-eval' {}", hashes.join(" "))
    };

    [
        "default-src 'self'",
        &script_src,
        "worker-src 'self' blob:",
        "style-src 'self' 'unsafe-inline'",
        "img-src 'self' data: blob: https:",
        "font-src 'self' data: blob:",
        "connect-src 'self' data: blob: https:",
        "object-src 'none'",
        "base-uri 'none'",
        "form-action 'none'",
    ]
    .join("; ")
}

/// Injects the Android early and deferred bridge `<script src="/.android/...">` tags
/// into `index.html` without introducing any inline script content.
///
/// - Injects `<script src="/.android/early.js"></script>` immediately before
///   `<script type="module" src="js/main.js"></script>` (falling back to before `</head>`).
/// - Injects `<script defer src="/.android/bridge.js"></script>` immediately before `</body>`.
pub fn inject_android_bridge(html: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(html);
    let mut out = text.into_owned();

    if !out.contains(EARLY_BRIDGE_TAG) {
        if let Some(idx) = out.find(MAIN_SCRIPT_TAG) {
            let injection = format!("{EARLY_BRIDGE_TAG}\n");
            out.insert_str(idx, &injection);
        } else if let Some(idx) = find_ascii_case_insensitive(out.as_bytes(), b"</head>") {
            let injection = format!("{EARLY_BRIDGE_TAG}\n");
            out.insert_str(idx, &injection);
        } else {
            out = format!("{EARLY_BRIDGE_TAG}\n{out}");
        }
    }

    if !out.contains(DEFER_BRIDGE_TAG) {
        if let Some(idx) = rfind_ascii_case_insensitive(out.as_bytes(), b"</body>") {
            let injection = format!("{DEFER_BRIDGE_TAG}\n");
            out.insert_str(idx, &injection);
        } else {
            out.push('\n');
            out.push_str(DEFER_BRIDGE_TAG);
        }
    }

    out.into_bytes()
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

fn find_closing_script(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut pos = start;
    while pos < bytes.len() {
        let rel = find_ascii_case_insensitive(&bytes[pos..], b"</script")?;
        let close_start = pos + rel;
        let mut cursor = close_start + b"</script".len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'>' {
            return Some((close_start, cursor + 1));
        }
        pos = close_start + b"</script".len();
    }
    None
}

/// Checks whether opening tag attributes contain a standalone `src=` attribute
/// (preceded by ASCII whitespace and outside quoted values), matching `\ssrc=`.
fn has_src_attribute(attrs: &[u8]) -> bool {
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < attrs.len() {
        let b = attrs[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
                i += 1;
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                    i += 1;
                } else if b.is_ascii_whitespace() {
                    let mut j = i + 1;
                    while j < attrs.len() && attrs[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j + 3 <= attrs.len() && attrs[j..j + 3].eq_ignore_ascii_case(b"src") {
                        let mut k = j + 3;
                        while k < attrs.len() && attrs[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < attrs.len() && attrs[k] == b'=' {
                            return true;
                        }
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
        }
    }
    false
}

fn find_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

fn rfind_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|w| w.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_real_index_html_importmap() {
        let index_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../index.html");
        let raw = std::fs::read(&index_path).expect("read real Folio index.html");

        let hashes = inline_script_hashes(&raw);
        assert_eq!(hashes.len(), 1, "expected exactly 1 inline script (importmap)");

        let expected_body = r#"{ "imports": { "three": "./vendor/three/three.module.min.js" } }"#;
        let expected_digest = BASE64.encode(Sha256::digest(expected_body.as_bytes()));
        assert_eq!(hashes[0], format!("'sha256-{expected_digest}'"));

        let policy = build_csp(&raw);
        assert!(policy.contains("default-src 'self'"));
        assert!(policy.contains(&format!("script-src 'self' 'wasm-unsafe-eval' 'sha256-{expected_digest}'")));
        assert!(policy.contains("worker-src 'self' blob:"));
        assert!(policy.contains("style-src 'self' 'unsafe-inline'"));
        assert!(policy.contains("img-src 'self' data: blob: https:"));
        assert!(policy.contains("font-src 'self' data: blob:"));
        assert!(policy.contains("connect-src 'self' data: blob: https:"));
        assert!(policy.contains("object-src 'none'"));
        assert!(policy.contains("base-uri 'none'"));
        assert!(policy.contains("form-action 'none'"));
        // Verify script-src does NOT contain unsafe-inline
        let script_directive = policy
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("script-src"))
            .unwrap();
        assert!(!script_directive.contains("unsafe-inline"));
    }

    #[test]
    fn bridge_injection_preserves_strict_csp_and_order() {
        let index_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../index.html");
        let raw = std::fs::read(&index_path).expect("read real Folio index.html");

        let csp_before = build_csp(&raw);
        let injected = inject_android_bridge(&raw);
        let csp_after = build_csp(&injected);
        assert_eq!(csp_before, csp_after, "bridge scripts must not add inline hashes");

        let injected_str = std::str::from_utf8(&injected).unwrap();
        let pos_early = injected_str.find(EARLY_BRIDGE_TAG).expect("early.js injected");
        let pos_main = injected_str.find(MAIN_SCRIPT_TAG).expect("main.js intact");
        let pos_bridge = injected_str.find(DEFER_BRIDGE_TAG).expect("bridge.js injected");
        let pos_body_end = injected_str.rfind("</body>").expect("</body> intact");

        assert!(pos_early < pos_main, "early.js must precede main.js");
        assert!(pos_main < pos_bridge, "bridge.js must follow main.js");
        assert!(pos_bridge < pos_body_end, "bridge.js must precede </body>");

        // Idempotent on second run
        let injected_twice = inject_android_bridge(&injected);
        assert_eq!(injected, injected_twice);
    }

    #[test]
    fn fallback_injection_without_main_script() {
        let html = b"<html><head><title>Test</title></head><body><p>Hi</p></body></html>";
        let injected = String::from_utf8(inject_android_bridge(html)).unwrap();
        let pos_early = injected.find(EARLY_BRIDGE_TAG).unwrap();
        let pos_head_end = injected.find("</head>").unwrap();
        let pos_bridge = injected.find(DEFER_BRIDGE_TAG).unwrap();
        let pos_body_end = injected.find("</body>").unwrap();
        assert!(pos_early < pos_head_end);
        assert!(pos_bridge < pos_body_end);
    }

    #[test]
    fn data_src_is_treated_as_inline_like_desktop() {
        let html = br#"<script data-src="x.js">console.log(1)</script><script src="a.js"></script>"#;
        let hashes = inline_script_hashes(html);
        assert_eq!(hashes.len(), 1);
    }
}
