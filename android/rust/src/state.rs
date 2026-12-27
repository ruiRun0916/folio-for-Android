//! Atomic JSON persistence for Android app preferences (`<filesDir>/app_state.json`).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::vault::generate_hex_token_16;

fn default_true() -> bool {
    true
}

/// Persistent Android-side settings for Folio.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppState {
    #[serde(default = "default_true")]
    pub keep_screen_on: bool,
    #[serde(default = "default_true")]
    pub immersive_reading: bool,
    #[serde(default = "default_true")]
    pub edge_gesture_exclusion: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub low_ram_mode: bool,
}

impl AppState {
    pub fn with_defaults(low_ram_mode: bool) -> Self {
        Self {
            keep_screen_on: true,
            immersive_reading: true,
            edge_gesture_exclusion: true,
            auto_check_updates: true,
            low_ram_mode,
        }
    }
}

/// Typed partial update payload accepting both `snake_case` and `camelCase` keys.
#[derive(Debug, Default, Deserialize)]
struct StatePatch {
    #[serde(default, alias = "keepScreenOn")]
    keep_screen_on: Option<bool>,
    #[serde(default, alias = "immersiveReading")]
    immersive_reading: Option<bool>,
    #[serde(default, alias = "edgeGestureExclusion")]
    edge_gesture_exclusion: Option<bool>,
    #[serde(default, alias = "autoCheckUpdates")]
    auto_check_updates: Option<bool>,
    #[serde(default, alias = "lowRamMode")]
    low_ram_mode: Option<bool>,
}

/// Thread-safe store managing `<filesDir>/app_state.json`.
pub struct StateStore {
    file_path: PathBuf,
    state: Mutex<AppState>,
}

impl StateStore {
    /// Loads `<files_dir>/app_state.json` if present, or initializes defaults.
    pub fn new(files_dir: &Path, default_low_ram: bool) -> Self {
        let file_path = files_dir.join("app_state.json");
        let initial = fs::read_to_string(&file_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<AppState>(&raw).ok())
            .unwrap_or_else(|| AppState::with_defaults(default_low_ram));

        Self {
            file_path,
            state: Mutex::new(initial),
        }
    }

    /// Returns a copy of the current state.
    pub fn get(&self) -> AppState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Serializes the current state to a JSON string.
    pub fn get_json(&self) -> String {
        let snapshot = self.get();
        serde_json::to_string(&snapshot).unwrap_or_else(|_| "{}".to_string())
    }

    /// Merges a JSON object patch (supporting both `snake_case` and `camelCase` keys)
    /// into the state, persists it atomically, and returns the updated JSON.
    pub fn merge_patch_json(&self, patch: &str) -> Result<String, String> {
        let parsed: StatePatch =
            serde_json::from_str(patch).map_err(|e| format!("invalid state patch JSON: {e}"))?;

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut updated = guard.clone();

        if let Some(v) = parsed.keep_screen_on {
            updated.keep_screen_on = v;
        }
        if let Some(v) = parsed.immersive_reading {
            updated.immersive_reading = v;
        }
        if let Some(v) = parsed.edge_gesture_exclusion {
            updated.edge_gesture_exclusion = v;
        }
        if let Some(v) = parsed.auto_check_updates {
            updated.auto_check_updates = v;
        }
        if let Some(v) = parsed.low_ram_mode {
            updated.low_ram_mode = v;
        }

        let json = serde_json::to_string(&updated)
            .map_err(|e| format!("failed to serialize app state: {e}"))?;
        atomic_write(&self.file_path, json.as_bytes())?;
        *guard = updated;
        Ok(json)
    }
}

/// Atomically writes `data` to `target` via sibling temp file + `sync_all` + `rename`.
pub(crate) fn atomic_write(target: &Path, data: &[u8]) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "target path has no parent directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("failed to create dir: {e}"))?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state");
    let suffix = generate_hex_token_16()?;
    let tmp_path = parent.join(format!(".{file_name}.tmp.{suffix}"));

    let write_res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("failed to create temp file: {e}"))?;
        f.write_all(data)
            .map_err(|e| format!("failed to write temp file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed to sync temp file: {e}"))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(e) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("failed to rename temp file: {e}"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_merge_and_reload_app_state() {
        let id = generate_hex_token_16().unwrap();
        let dir = std::env::temp_dir().join(format!("folio-state-test-{id}"));
        fs::create_dir_all(&dir).unwrap();

        let store = StateStore::new(&dir, true);
        let initial = store.get();
        assert!(initial.keep_screen_on);
        assert!(initial.immersive_reading);
        assert!(initial.edge_gesture_exclusion);
        assert!(initial.auto_check_updates);
        assert!(initial.low_ram_mode);

        // Merge snake_case and camelCase keys
        let updated_json = store
            .merge_patch_json(
                r#"{"keep_screen_on":false,"immersiveReading":false,"low_ram_mode":false,"unknownKey":123}"#,
            )
            .unwrap();
        assert!(updated_json.contains("\"keep_screen_on\":false"));
        assert!(updated_json.contains("\"immersive_reading\":false"));
        assert!(updated_json.contains("\"edge_gesture_exclusion\":true"));

        // Reload from disk verifies persistence
        let reloaded = StateStore::new(&dir, true);
        assert_eq!(reloaded.get(), store.get());
        assert!(!reloaded.get().low_ram_mode);

        // Invalid patch fails without clobbering existing state
        assert!(store.merge_patch_json("not json").is_err());
        assert!(store.merge_patch_json("[1,2,3]").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
