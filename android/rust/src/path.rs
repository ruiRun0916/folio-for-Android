//! Strict URL origin validation, path normalization, file type checks, and filename sanitization.

/// Canonical Android WebView virtual origin host.
pub const APP_HOST: &str = "appassets.androidplatform.net";

/// Canonical Android WebView virtual origin URL (no trailing slash).
pub const APP_ORIGIN: &str = "https://appassets.androidplatform.net";

/// Extracts the raw URL path (without query string or fragment) if and only if
/// `url` belongs to `https://appassets.androidplatform.net` (with optional `:443`).
pub fn parse_app_url(url: &str) -> Option<&str> {
    let rest = strip_ascii_prefix_ignore_case(url, "https://")?;
    let auth_end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..auth_end];

    // Reject credentials (`user@host`) or empty host.
    if authority.is_empty() || authority.contains('@') {
        return None;
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };

    if !host.eq_ignore_ascii_case(APP_HOST) {
        return None;
    }
    if let Some(p) = port {
        if p != "443" {
            return None;
        }
    }

    let after_auth = &rest[auth_end..];
    let path_end = after_auth
        .find(['?', '#'])
        .unwrap_or(after_auth.len());
    let raw_path = &after_auth[..path_end];

    if raw_path.is_empty() {
        Some("/")
    } else {
        Some(raw_path)
    }
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let pbytes = prefix.as_bytes();
    if bytes.len() < pbytes.len() {
        return None;
    }
    if bytes[..pbytes.len()].eq_ignore_ascii_case(pbytes) {
        Some(&s[pbytes.len()..])
    } else {
        None
    }
}

/// Strictly percent-decodes a UTF-8 string. Returns `None` on malformed `%` escapes
/// or invalid UTF-8 sequences.
pub fn percent_decode_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Checks whether a decoded path string contains any unsafe characters or traversal segments.
fn contains_unsafe_path_tokens(s: &str) -> bool {
    if s.bytes().any(|b| b == 0 || b == b'\\' || b < 0x20 || b == 0x7f) {
        return true;
    }
    for seg in s.split('/') {
        if seg == ".." {
            return true;
        }
    }
    false
}

/// Strictly decodes a raw URL path and rejects traversal (including double/triple-encoded
/// traversal such as `%2e%2e`, `%252e%252e`, `/..%2f..%2fpackage.json`), null bytes,
/// backslashes, and control characters.
///
/// Returns the decoded path with a leading `/` (or `None` if rejected).
pub fn decode_safe_url_path(raw_path: &str) -> Option<String> {
    let stripped = raw_path
        .split(['?', '#'])
        .next()
        .unwrap_or(raw_path);

    if !stripped.starts_with('/') {
        return None;
    }

    // Check raw form for obvious NUL / backslash / control chars before decoding.
    if contains_unsafe_path_tokens(stripped) {
        return None;
    }

    let decoded = percent_decode_strict(stripped)?;
    if contains_unsafe_path_tokens(&decoded) {
        return None;
    }

    // Reject double/multi-encoded traversal, slashes, backslashes, or null bytes.
    let mut probe = decoded.clone();
    for _ in 0..3 {
        if !probe.contains('%') {
            break;
        }
        let lower = probe.to_ascii_lowercase();
        if lower.contains("%2e")
            || lower.contains("%2f")
            || lower.contains("%5c")
            || lower.contains("%00")
            || lower.contains("%25")
        {
            return None;
        }
        match percent_decode_strict(&probe) {
            Some(next) => {
                if contains_unsafe_path_tokens(&next) {
                    return None;
                }
                if next == probe {
                    break;
                }
                probe = next;
            }
            None => break,
        }
    }

    Some(decoded)
}

/// Normalizes a URL path (starting with `/`) into a safe relative web asset path.
///
/// - Maps `/` to `"index.html"`.
/// - Rejects path traversal (`..`), double-encoded traversal, null bytes, backslashes,
///   and Windows drive prefixes (`C:...`).
pub fn normalize_web_path(raw_path: &str) -> Option<String> {
    let decoded = decode_safe_url_path(raw_path)?;

    let mut segments: Vec<&str> = Vec::new();
    for seg in decoded.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        // Reject Windows drive-letter escapes like `/C:/Windows/...`
        if segments.is_empty() && seg.contains(':') {
            return None;
        }
        segments.push(seg);
    }

    if segments.is_empty() {
        Some("index.html".to_string())
    } else {
        Some(segments.join("/"))
    }
}

/// Returns `true` if `name` has a Folio-supported document, text, or backup extension.
pub fn is_supported_file(name: &str) -> bool {
    let filename = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let ext = match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext,
        _ => return false,
    };

    matches!(
        ext.to_ascii_lowercase().as_str(),
        "pdf"
            | "epub"
            | "txt"
            | "text"
            | "md"
            | "markdown"
            | "mdown"
            | "mkd"
            | "xml"
            | "tei"
            | "json"
            | "gz"
            | "zip"
    )
}

/// Sanitizes a filename so it is safe on Android/POSIX/FAT32 filesystems for exports.
///
/// Preserves Unicode book titles while stripping directory separators, traversal
/// sequences, control characters, and reserved filesystem characters.
pub fn sanitize_filename(name: &str) -> String {
    // Take only the last path component if a path was supplied.
    let base = name
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or("");

    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        let code = ch as u32;
        if code < 0x20
            || code == 0x7f
            || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }

    let trimmed_outer = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    let mut normalized = trimmed_outer.to_string();

    // Neutralize any remaining interior `..` runs.
    while normalized.contains("..") {
        normalized = normalized.replace("..", "_");
    }

    let trimmed = normalized.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        return "export.bin".to_string();
    }

    // Limit to 180 UTF-8 bytes while preserving extension where possible.
    const MAX_BYTES: usize = 180;
    if trimmed.len() <= MAX_BYTES {
        return trimmed.to_string();
    }

    if let Some((stem, ext)) = trimmed.rsplit_once('.') {
        if !stem.is_empty() && !ext.is_empty() && ext.len() <= 24 {
            let budget = MAX_BYTES.saturating_sub(ext.len() + 1);
            let cut = truncate_utf8_boundary(stem, budget).trim_end_matches([' ', '.']);
            if !cut.is_empty() {
                return format!("{cut}.{ext}");
            }
        }
    }

    let cut = truncate_utf8_boundary(trimmed, MAX_BYTES).trim_end_matches([' ', '.']);
    if cut.is_empty() {
        "export.bin".to_string()
    } else {
        cut.to_string()
    }
}

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_app_origin_strictly() {
        assert_eq!(parse_app_url("https://appassets.androidplatform.net/"), Some("/"));
        assert_eq!(parse_app_url("https://appassets.androidplatform.net"), Some("/"));
        assert_eq!(
            parse_app_url("https://appassets.androidplatform.net:443/js/main.js?x=1#top"),
            Some("/js/main.js")
        );
        assert_eq!(
            parse_app_url("HTTPS://APPASSETS.ANDROIDPLATFORM.NET/css/app.css"),
            Some("/css/app.css")
        );
        // Reject non-https, wrong host, userinfo, wrong port
        assert_eq!(parse_app_url("http://appassets.androidplatform.net/"), None);
        assert_eq!(parse_app_url("https://appassets.androidplatform.net.evil.com/"), None);
        assert_eq!(parse_app_url("https://user@appassets.androidplatform.net/"), None);
        assert_eq!(parse_app_url("https://appassets.androidplatform.net:8080/"), None);
        assert_eq!(parse_app_url("https://example.com/index.html"), None);
        assert_eq!(parse_app_url("file:///etc/passwd"), None);
    }

    #[test]
    fn normalizes_valid_paths() {
        assert_eq!(normalize_web_path("/"), Some("index.html".to_string()));
        assert_eq!(normalize_web_path("/index.html"), Some("index.html".to_string()));
        assert_eq!(normalize_web_path("/js/main.js"), Some("js/main.js".to_string()));
        assert_eq!(
            normalize_web_path("/assets/catalogue/standard.txt?v=1"),
            Some("assets/catalogue/standard.txt".to_string())
        );
        assert_eq!(
            normalize_web_path("/./js//main.js"),
            Some("js/main.js".to_string())
        );
        assert_eq!(
            normalize_web_path("/dir/my%20file.txt"),
            Some("dir/my file.txt".to_string())
        );
    }

    #[test]
    fn rejects_all_traversal_and_escape_vectors() {
        let attacks = [
            "/..%2f..%2fpackage.json",
            "/%2e%2e/package.json",
            "/%2E%2E/%2E%2E/etc/passwd",
            "/%252e%252e/package.json",
            "/%252e%252e%252fpackage.json",
            "/js/../../etc/passwd",
            "/js/..",
            "/..",
            "/js/..\\..\\etc\\passwd",
            "/js/%5c..%5csecret",
            "/js/main.js%00.png",
            "/js/main.js\0.png",
            "/js/%ZZinvalid",
            "/js/%2",
            "/C:/Windows/win.ini",
            "relative/no-leading-slash",
            "/js/line\nbreak.js",
        ];
        for attack in attacks {
            assert_eq!(
                normalize_web_path(attack),
                None,
                "expected rejection for attack vector: {attack:?}"
            );
        }
    }

    #[test]
    fn checks_supported_files() {
        for ok in [
            "book.pdf",
            "BOOK.PDF",
            "/path/to/novel.epub",
            "chapter.txt",
            "notes.text",
            "readme.md",
            "doc.markdown",
            "doc.mdown",
            "doc.mkd",
            "drama.xml",
            "corpus.tei",
            "library.json",
            "corpus.gz",
            "backup.zip",
        ] {
            assert!(is_supported_file(ok), "expected supported: {ok}");
        }
        for bad in [
            "photo.png",
            "app.apk",
            "script.js",
            "archive.tar",
            ".pdf",
            "noext",
            "",
        ] {
            assert!(!is_supported_file(bad), "expected unsupported: {bad}");
        }
    }

    #[test]
    fn sanitizes_export_filenames() {
        assert_eq!(sanitize_filename("Les Misérables (1862).pdf"), "Les Misérables (1862).pdf");
        assert_eq!(sanitize_filename("紅楼夢.epub"), "紅楼夢.epub");
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("a:b*c?d<e>f|g.pdf"), "a_b_c_d_e_f_g.pdf");
        assert_eq!(sanitize_filename("..."), "export.bin");
        assert_eq!(sanitize_filename(""), "export.bin");
        assert_eq!(sanitize_filename("  .hidden..file.pdf. "), "hidden_file.pdf");

        let long_name = format!("{}.pdf", "あ".repeat(100));
        let sanitized = sanitize_filename(&long_name);
        assert!(sanitized.len() <= 180);
        assert!(sanitized.ends_with(".pdf"));
    }
}
