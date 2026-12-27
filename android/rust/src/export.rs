//! Thread-safe streaming chunked export manager.
//!
//! Writes large exports (annotated PDFs, ZIP library backups) incrementally into
//! `<cacheDir>/exports/` with buffered I/O, incremental SHA-256 verification, and
//! magic-byte format detection using O(1) memory regardless of file size.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::path::sanitize_filename;
use crate::vault::{bytes_to_hex_lower, generate_hex_token_16};

/// Maximum allowed single export size (8 GiB safety cap).
pub const MAX_EXPORT_BYTES: u64 = 8 * 1024 * 1024 * 1024;

const WRITER_BUF_CAPACITY: usize = 64 * 1024;

struct ExportSession {
    temp_path: PathBuf,
    file_name: String,
    mime_type: String,
    expected_bytes: Option<u64>,
    written_bytes: u64,
    hasher: Sha256,
    magic_buf: Vec<u8>,
    writer: BufWriter<File>,
}

/// JSON-serializable result of a completed export session.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub ok: bool,
    pub path: String,
    pub file_name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub sha256: String,
    pub detected_format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ExportResult {
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            path: String::new(),
            file_name: String::new(),
            mime_type: String::new(),
            bytes: 0,
            sha256: String::new(),
            detected_format: "other".to_string(),
            warning: None,
            error: Some(message.into()),
        }
    }
}

/// Thread-safe manager of active streaming export sessions.
pub struct ExportManager {
    exports_dir: PathBuf,
    sessions: Mutex<HashMap<String, ExportSession>>,
}

impl ExportManager {
    /// Creates an export manager storing temp files under `<cache_dir>/exports`.
    pub fn new(cache_dir: &Path) -> Self {
        Self {
            exports_dir: cache_dir.join("exports"),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Starts a new streaming export session and returns its unique `export_id`.
    pub fn begin(
        &self,
        file_name: &str,
        mime_type: &str,
        total_bytes: i64,
    ) -> Result<String, String> {
        if total_bytes < 0 {
            return Err("total_bytes must not be negative".to_string());
        }
        let expected_bytes = if total_bytes == 0 {
            None
        } else {
            let total = total_bytes as u64;
            if total > MAX_EXPORT_BYTES {
                return Err(format!(
                    "export exceeds safety limit of {MAX_EXPORT_BYTES} bytes"
                ));
            }
            Some(total)
        };

        fs::create_dir_all(&self.exports_dir)
            .map_err(|e| format!("failed to create exports directory: {e}"))?;

        let clean_name = sanitize_filename(file_name);
        let export_id = generate_hex_token_16()?;
        let temp_name = format!("export-{export_id}-{clean_name}");
        let temp_path = self.exports_dir.join(temp_name);

        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|e| format!("failed to create export file: {e}"))?;

        let mime = if mime_type.trim().is_empty() {
            "application/octet-stream".to_string()
        } else {
            mime_type.trim().to_string()
        };

        let session = ExportSession {
            temp_path,
            file_name: clean_name,
            mime_type: mime,
            expected_bytes,
            written_bytes: 0,
            hasher: Sha256::new(),
            magic_buf: Vec::with_capacity(8),
            writer: BufWriter::with_capacity(WRITER_BUF_CAPACITY, file),
        };

        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(export_id.clone(), session);
        Ok(export_id)
    }

    /// Decodes a base64 chunk and appends it to the active export session.
    pub fn write_chunk(&self, export_id: &str, base64_chunk: &str) -> Result<(), String> {
        let trimmed = base64_chunk.trim();
        let bytes = if trimmed.is_empty() {
            Vec::new()
        } else {
            BASE64
                .decode(trimmed)
                .map_err(|e| format!("invalid base64 chunk: {e}"))?
        };

        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(session) = guard.get_mut(export_id) else {
            return Err("unknown export session".to_string());
        };

        let next_total = session
            .written_bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| "export byte count overflow".to_string())?;

        if next_total > MAX_EXPORT_BYTES {
            if let Some(removed) = guard.remove(export_id) {
                drop(removed.writer);
                let _ = fs::remove_file(&removed.temp_path);
            }
            return Err(format!(
                "export exceeded safety limit of {MAX_EXPORT_BYTES} bytes"
            ));
        }

        if session.magic_buf.len() < 8 && !bytes.is_empty() {
            let need = 8 - session.magic_buf.len();
            let take = need.min(bytes.len());
            session.magic_buf.extend_from_slice(&bytes[..take]);
        }

        session.hasher.update(&bytes);
        if let Err(e) = session.writer.write_all(&bytes) {
            if let Some(removed) = guard.remove(export_id) {
                drop(removed.writer);
                let _ = fs::remove_file(&removed.temp_path);
            }
            return Err(format!("export write failed: {e}"));
        }
        session.written_bytes = next_total;
        Ok(())
    }

    /// Flushes, fsyncs, and closes an active export session, returning integrity metadata.
    pub fn finish(&self, export_id: &str) -> ExportResult {
        let mut session = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            match guard.remove(export_id) {
                Some(s) => s,
                None => return ExportResult::err("unknown export session"),
            }
        };

        if let Err(e) = session.writer.flush() {
            let _ = fs::remove_file(&session.temp_path);
            return ExportResult::err(format!("export flush failed: {e}"));
        }
        if let Err(e) = session.writer.get_ref().sync_all() {
            let _ = fs::remove_file(&session.temp_path);
            return ExportResult::err(format!("export sync failed: {e}"));
        }
        // Close file handle explicitly before handing path to Android SAF/FileProvider.
        drop(session.writer);

        let digest = session.hasher.finalize();
        let sha256 = bytes_to_hex_lower(&digest);
        let detected_format = detect_magic_format(&session.magic_buf).to_string();

        let mut warnings = Vec::new();
        if let Some(expected) = session.expected_bytes {
            if expected != session.written_bytes {
                warnings.push(format!(
                    "expected {expected} bytes, wrote {}",
                    session.written_bytes
                ));
            }
        }
        if session.mime_type.eq_ignore_ascii_case("application/pdf") && detected_format != "pdf" {
            warnings.push(format!(
                "mime type is application/pdf but magic bytes detected '{detected_format}'"
            ));
        } else if session.mime_type.eq_ignore_ascii_case("application/zip")
            && detected_format != "zip"
        {
            warnings.push(format!(
                "mime type is application/zip but magic bytes detected '{detected_format}'"
            ));
        }

        let warning = if warnings.is_empty() {
            None
        } else {
            Some(warnings.join("; "))
        };

        ExportResult {
            ok: true,
            path: session.temp_path.to_string_lossy().into_owned(),
            file_name: session.file_name,
            mime_type: session.mime_type,
            bytes: session.written_bytes,
            sha256,
            detected_format,
            warning,
            error: None,
        }
    }

    /// Aborts an in-progress export session and deletes its partial temp file.
    pub fn abort(&self, export_id: &str) -> bool {
        let removed = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(export_id)
        };
        if let Some(session) = removed {
            drop(session.writer);
            let _ = fs::remove_file(&session.temp_path);
            true
        } else {
            false
        }
    }

    /// Cleans up stale files under `<cacheDir>/exports` while sparing active sessions.
    pub fn cleanup_stale_sessions(&self, max_age_secs: u64) -> usize {
        let active: HashSet<PathBuf> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.values().map(|s| s.temp_path.clone()).collect()
        };
        cleanup_dir_excluding(&self.exports_dir, max_age_secs, &active)
    }
}

/// Detects binary format from leading magic bytes (`"pdf"`, `"zip"`, `"gzip"`, or `"other"`).
pub fn detect_magic_format(header: &[u8]) -> &'static str {
    if header.starts_with(b"%PDF-") {
        "pdf"
    } else if header.starts_with(b"PK\x03\x04")
        || header.starts_with(b"PK\x05\x06")
        || header.starts_with(b"PK\x07\x08")
    {
        "zip"
    } else if header.starts_with(b"\x1f\x8b") {
        "gzip"
    } else {
        "other"
    }
}

/// Removes stale temp files under `<cache_dir>/exports` older than `max_age_secs`.
pub fn cleanup_stale(cache_dir: &Path, max_age_secs: u64) -> usize {
    cleanup_dir_excluding(&cache_dir.join("exports"), max_age_secs, &HashSet::new())
}

/// Removes stale regular files inside `dir` older than `max_age_secs`, skipping `exclude`.
pub fn cleanup_dir_excluding(
    dir: &Path,
    max_age_secs: u64,
    exclude: &HashSet<PathBuf>,
) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let max_age = Duration::from_secs(max_age_secs);
    let mut removed = 0usize;

    for entry in entries.flatten() {
        let path = entry.path();
        if exclude.contains(&path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let is_old = if max_age_secs == 0 {
            true
        } else {
            meta.modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .map(|age| age >= max_age)
                .unwrap_or(false)
        };
        if is_old && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }

    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache_dir(label: &str) -> PathBuf {
        let id = generate_hex_token_16().unwrap();
        let dir = std::env::temp_dir().join(format!("folio-export-test-{label}-{id}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn multi_chunk_pdf_export_verifies_sha256_and_magic() {
        let dir = temp_cache_dir("pdf");
        let mgr = ExportManager::new(&dir);

        let chunk1 = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\n";
        let chunk2 = b"endobj\n%%EOF\n";
        let mut full = Vec::new();
        full.extend_from_slice(chunk1);
        full.extend_from_slice(chunk2);

        let id = mgr
            .begin("../My Book: Vol 1.pdf", "application/pdf", full.len() as i64)
            .unwrap();
        mgr.write_chunk(&id, &BASE64.encode(chunk1)).unwrap();
        mgr.write_chunk(&id, &BASE64.encode(chunk2)).unwrap();

        let res = mgr.finish(&id);
        assert!(res.ok);
        assert_eq!(res.file_name, "My Book_ Vol 1.pdf");
        assert_eq!(res.mime_type, "application/pdf");
        assert_eq!(res.bytes, full.len() as u64);
        assert_eq!(res.detected_format, "pdf");
        assert!(res.warning.is_none());

        let expected_hash = bytes_to_hex_lower(&Sha256::digest(&full));
        assert_eq!(res.sha256, expected_hash);
        assert_eq!(fs::read(&res.path).unwrap(), full);

        // Finishing twice fails cleanly
        assert!(!mgr.finish(&id).ok);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_chunk_zip_export_and_abort_cleanup() {
        let dir = temp_cache_dir("zip");
        let mgr = ExportManager::new(&dir);

        // Split ZIP magic across two tiny chunks to test magic_buf stitching
        let id = mgr
            .begin("folio-backup.zip", "application/zip", 0)
            .unwrap();
        mgr.write_chunk(&id, &BASE64.encode(b"PK")).unwrap();
        mgr.write_chunk(&id, &BASE64.encode(b"\x03\x04payload")).unwrap();
        let res = mgr.finish(&id);
        assert!(res.ok);
        assert_eq!(res.detected_format, "zip");
        assert!(res.warning.is_none());
        assert_eq!(res.bytes, 11);

        // Abort deletes temp file
        let id2 = mgr.begin("partial.pdf", "application/pdf", 100).unwrap();
        mgr.write_chunk(&id2, &BASE64.encode(b"%PDF-1.4")).unwrap();
        assert!(mgr.abort(&id2));
        assert!(!mgr.abort(&id2));

        // Cleanup stale with max_age=0 removes finished file
        let removed = cleanup_stale(&dir, 0);
        assert_eq!(removed, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn warns_on_magic_mismatch_without_failing() {
        let dir = temp_cache_dir("warn");
        let mgr = ExportManager::new(&dir);
        let id = mgr.begin("fake.pdf", "application/pdf", 5).unwrap();
        mgr.write_chunk(&id, &BASE64.encode(b"hello")).unwrap();
        let res = mgr.finish(&id);
        assert!(res.ok);
        assert_eq!(res.detected_format, "other");
        assert!(res.warning.is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
