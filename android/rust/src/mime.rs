//! MIME type and charset resolution for Android WebView `WebResourceResponse`.
//!
//! Android's `WebResourceResponse(mimeType, encoding, ...)` expects the bare MIME
//! type (without `; charset=...`) and encoding as separate arguments.

/// Resolved MIME type and optional text encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MimeInfo {
    /// Bare MIME type without parameters (e.g. `"text/html"`).
    pub mime: &'static str,
    /// Optional encoding (e.g. `Some("utf-8")` for text assets, `None` for binary).
    pub encoding: Option<&'static str>,
}

impl MimeInfo {
    pub const fn new(mime: &'static str, encoding: Option<&'static str>) -> Self {
        Self { mime, encoding }
    }

    /// Formats a standard HTTP `Content-Type` header value.
    pub fn content_type_header(&self) -> String {
        match self.encoding {
            Some(enc) => format!("{}; charset={}", self.mime, enc),
            None => self.mime.to_string(),
        }
    }
}

/// Resolves a path or filename to its MIME type and optional UTF-8 encoding.
pub fn resolve_mime(path: &str) -> MimeInfo {
    let filename = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext,
        _ => return MimeInfo::new("application/octet-stream", None),
    };

    if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") {
        MimeInfo::new("text/html", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs") {
        MimeInfo::new("text/javascript", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("css") {
        MimeInfo::new("text/css", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("text") {
        MimeInfo::new("text/plain", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("json") {
        MimeInfo::new("application/json", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("webmanifest") {
        MimeInfo::new("application/manifest+json", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("webp") {
        MimeInfo::new("image/webp", None)
    } else if ext.eq_ignore_ascii_case("png") {
        MimeInfo::new("image/png", None)
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        MimeInfo::new("image/jpeg", None)
    } else if ext.eq_ignore_ascii_case("svg") {
        MimeInfo::new("image/svg+xml", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("woff2") {
        MimeInfo::new("font/woff2", None)
    } else if ext.eq_ignore_ascii_case("ttf") {
        MimeInfo::new("font/ttf", None)
    } else if ext.eq_ignore_ascii_case("pfb") {
        MimeInfo::new("application/x-font-type1", None)
    } else if ext.eq_ignore_ascii_case("bcmap") || ext.eq_ignore_ascii_case("bin") {
        MimeInfo::new("application/octet-stream", None)
    } else if ext.eq_ignore_ascii_case("pdf") {
        MimeInfo::new("application/pdf", None)
    } else if ext.eq_ignore_ascii_case("epub") {
        MimeInfo::new("application/epub+zip", None)
    } else if ext.eq_ignore_ascii_case("md")
        || ext.eq_ignore_ascii_case("markdown")
        || ext.eq_ignore_ascii_case("mdown")
        || ext.eq_ignore_ascii_case("mkd")
    {
        MimeInfo::new("text/markdown", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("xml") || ext.eq_ignore_ascii_case("tei") {
        MimeInfo::new("application/xml", Some("utf-8"))
    } else if ext.eq_ignore_ascii_case("zip") {
        MimeInfo::new("application/zip", None)
    } else if ext.eq_ignore_ascii_case("gz") {
        MimeInfo::new("application/gzip", None)
    } else {
        MimeInfo::new("application/octet-stream", None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_folio_asset_types() {
        let cases = [
            ("index.html", "text/html", Some("utf-8")),
            ("js/main.js", "text/javascript", Some("utf-8")),
            ("vendor/pdfjs/pdf.min.mjs", "text/javascript", Some("utf-8")),
            ("css/app.css", "text/css", Some("utf-8")),
            ("assets/catalogue/standard.txt", "text/plain", Some("utf-8")),
            ("data/book.json", "application/json", Some("utf-8")),
            ("manifest.webmanifest", "application/manifest+json", Some("utf-8")),
            ("assets/oak.webp", "image/webp", None),
            ("icons/icon-192.png", "image/png", None),
            ("cover.jpg", "image/jpeg", None),
            ("cover.JPEG", "image/jpeg", None),
            ("icon.svg", "image/svg+xml", Some("utf-8")),
            ("fonts/folio-serif.woff2", "font/woff2", None),
            ("vendor/pdfjs/standard_fonts/LiberationSans-Regular.ttf", "font/ttf", None),
            ("vendor/pdfjs/standard_fonts/FoxitSerif.pfb", "application/x-font-type1", None),
            ("vendor/pdfjs/cmaps/Adobe-GB1-UCS2.bcmap", "application/octet-stream", None),
            ("assets/type/garamond-r.bin", "application/octet-stream", None),
            ("book.pdf", "application/pdf", None),
            ("book.epub", "application/epub+zip", None),
            ("notes.md", "text/markdown", Some("utf-8")),
            ("tei.xml", "application/xml", Some("utf-8")),
            ("backup.zip", "application/zip", None),
            ("archive.gz", "application/gzip", None),
        ];
        for (path, mime, enc) in cases {
            let info = resolve_mime(path);
            assert_eq!(info.mime, mime, "path={path}");
            assert_eq!(info.encoding, enc, "path={path}");
        }
    }

    #[test]
    fn handles_dotfiles_and_unknown_extensions() {
        assert_eq!(resolve_mime(".nojekyll"), MimeInfo::new("application/octet-stream", None));
        assert_eq!(resolve_mime("foo.bar/LICENSE"), MimeInfo::new("application/octet-stream", None));
        assert_eq!(resolve_mime("file.unknown"), MimeInfo::new("application/octet-stream", None));
        assert_eq!(
            resolve_mime("index.html").content_type_header(),
            "text/html; charset=utf-8"
        );
        assert_eq!(resolve_mime("a.webp").content_type_header(), "image/webp");
    }
}
