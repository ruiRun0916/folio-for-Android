//! Thread-safe one-time token vault for secure `/.open/<token>` file handoff.
//!
//! Each registered file receives a 128-bit cryptographically random hex token
//! valid for a single read within 10 minutes. Any replay or unknown token fails.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Default token lifetime: 10 minutes.
pub const DEFAULT_TOKEN_TTL: Duration = Duration::from_secs(600);

/// A registered file awaiting one-time consumption by WebView.
#[derive(Debug, Clone)]
pub struct VaultEntry {
    pub file_path: String,
    pub display_name: String,
    pub relative_path: String,
    pub created_at: Instant,
}

/// JSON payload returned to Android/Kotlin upon successful single-use token consumption.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsumedTokenInfo {
    pub path: String,
    pub display_name: String,
    pub relative_path: String,
    pub mime_type: &'static str,
}

impl VaultEntry {
    pub fn into_consumed_info(self) -> ConsumedTokenInfo {
        ConsumedTokenInfo {
            path: self.file_path,
            display_name: self.display_name,
            relative_path: self.relative_path,
            mime_type: "application/octet-stream",
        }
    }
}

/// Thread-safe one-time token vault.
pub struct TokenVault {
    entries: Mutex<HashMap<String, VaultEntry>>,
    ttl: Duration,
}

impl Default for TokenVault {
    fn default() -> Self {
        Self::new()
    }
}

impl TokenVault {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_TOKEN_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    /// Registers a file path and returns a fresh 32-char lowercase hex token.
    pub fn register(
        &self,
        file_path: String,
        display_name: String,
        relative_path: String,
    ) -> Result<String, String> {
        if file_path.is_empty() {
            return Err("file_path must not be empty".to_string());
        }
        let token = generate_hex_token_16()?;
        let entry = VaultEntry {
            file_path,
            display_name,
            relative_path,
            created_at: Instant::now(),
        };

        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        sweep_map(&mut guard, self.ttl);
        guard.insert(token.clone(), entry);
        Ok(token)
    }

    /// Atomically removes and returns the entry for `token` if present and not expired.
    ///
    /// A second call with the same token always returns `None` (replay protection).
    pub fn consume(&self, token: &str) -> Option<VaultEntry> {
        if token.len() != 32 || !token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.remove(token)?;
        if entry.created_at.elapsed() >= self.ttl {
            return None;
        }
        Some(entry)
    }

    /// Removes all expired entries and returns how many were swept.
    pub fn sweep_expired(&self) -> usize {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        sweep_map(&mut guard, self.ttl)
    }

    /// Returns the number of currently stored entries (mostly for diagnostics/tests).
    pub fn len(&self) -> usize {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        guard.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn sweep_map(map: &mut HashMap<String, VaultEntry>, ttl: Duration) -> usize {
    let before = map.len();
    map.retain(|_, v| v.created_at.elapsed() < ttl);
    before.saturating_sub(map.len())
}

/// Generates 16 cryptographically random bytes encoded as 32 lowercase hex chars.
pub fn generate_hex_token_16() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("CSPRNG error: {e}"))?;
    Ok(bytes_to_hex_lower(&bytes))
}

/// Encodes arbitrary bytes as lowercase hexadecimal.
pub fn bytes_to_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_use_and_replay_protection() {
        let vault = TokenVault::new();
        let token = vault
            .register(
                "/cache/imports/book.pdf".into(),
                "book.pdf".into(),
                "Shelf/book.pdf".into(),
            )
            .unwrap();

        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

        // First consume succeeds
        let entry = vault.consume(&token).expect("first consume should succeed");
        assert_eq!(entry.file_path, "/cache/imports/book.pdf");
        assert_eq!(entry.display_name, "book.pdf");
        assert_eq!(entry.relative_path, "Shelf/book.pdf");

        let json = serde_json::to_string(&entry.into_consumed_info()).unwrap();
        assert!(json.contains("\"mimeType\":\"application/octet-stream\""));
        assert!(json.contains("\"displayName\":\"book.pdf\""));

        // Replay ALWAYS fails
        assert!(vault.consume(&token).is_none());
        // Unknown token fails
        assert!(vault.consume("none").is_none());
        assert!(vault.consume(&"0".repeat(32)).is_none());
    }

    #[test]
    fn expired_tokens_fail_and_sweep() {
        let vault = TokenVault::with_ttl(Duration::from_millis(15));
        let t1 = vault.register("/a.pdf".into(), "a.pdf".into(), String::new()).unwrap();
        let t2 = vault.register("/b.pdf".into(), "b.pdf".into(), String::new()).unwrap();

        std::thread::sleep(Duration::from_millis(30));

        assert!(vault.consume(&t1).is_none(), "expired token must not be consumed");
        let swept = vault.sweep_expired();
        assert_eq!(swept, 1, "remaining expired token should be swept");
        assert!(vault.consume(&t2).is_none());
        assert!(vault.is_empty());
    }
}
